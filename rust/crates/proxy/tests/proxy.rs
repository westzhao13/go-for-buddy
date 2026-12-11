use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use futures_util::StreamExt;
use goforbuddy_core::session::session_id_for_body;
use goforbuddy_proxy::server::{
    bind_and_serve, header_bytes, serve, within_header_limit, ProxyConfig, ServeError,
    MAX_HEADER_BYTES,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

#[derive(Clone, Debug, Default)]
struct Recorded {
    method: Option<String>,
    path: Option<String>,
    headers: HashMap<String, String>,
    body: Option<Vec<u8>>,
}

#[derive(Clone, Default)]
struct UpstreamState {
    last: Arc<Mutex<Recorded>>,
}

impl UpstreamState {
    fn record(&self, method: &Method, uri: &axum::http::Uri, headers: &HeaderMap, body: Vec<u8>) {
        let mut map = HashMap::new();
        for (name, value) in headers {
            if let Ok(value) = value.to_str() {
                map.insert(name.as_str().to_string(), value.to_string());
            }
        }
        *self.last.lock().unwrap() = Recorded {
            method: Some(method.to_string()),
            path: Some(
                uri.path_and_query()
                    .map(|pq| pq.as_str().to_string())
                    .unwrap_or_default(),
            ),
            headers: map,
            body: Some(body),
        };
    }

    fn take(&self) -> Recorded {
        let mut guard = self.last.lock().unwrap();
        std::mem::take(&mut *guard)
    }
}

async fn spawn_upstream() -> (SocketAddr, UpstreamState) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let state = UpstreamState::default();
    let models_state = state.clone();
    let chat_state = state.clone();

    let app = Router::new()
        .route(
            "/inference/go/openai/v1/models",
            get(move |request: Request<Body>| async move {
                let (parts, body) = request.into_parts();
                let query = parts.uri.query().map(str::to_string);
                models_state.record(
                    &parts.method,
                    &parts.uri,
                    &parts.headers,
                    axum::body::to_bytes(body, 1024 * 1024)
                        .await
                        .unwrap_or_default()
                        .to_vec(),
                );
                if query.map(|q| q.contains("fail=1")).unwrap_or(false) {
                    return (
                        StatusCode::UNAUTHORIZED,
                        axum::Json(serde_json::json!({"error":{"message":"bad key","type":"upstream_error"}})),
                    )
                        .into_response();
                }
                (
                    StatusCode::OK,
                    axum::Json(serde_json::json!({
                        "object": "list",
                        "data": [{"id": "model-a"}]
                    })),
                )
                    .into_response()
            }),
        )
        .route(
            "/inference/go/openai/v1/chat/completions",
            post(move |request: Request<Body>| async move {
                let (parts, request_body) = request.into_parts();
                let body = axum::body::to_bytes(request_body, 32 * 1024 * 1024)
                    .await
                    .unwrap_or_default();
                chat_state.record(&parts.method, &parts.uri, &parts.headers, body.to_vec());

                let streaming = serde_json::from_slice::<serde_json::Value>(&body)
                    .ok()
                    .and_then(|value| value.get("stream")?.as_bool())
                    .unwrap_or(false);
                if streaming {
                    let stream = futures_util::stream::iter(vec![
                        Ok::<_, std::io::Error>(bytes::Bytes::from("data: one\n\n")),
                        Ok(bytes::Bytes::from("data: two\n\n")),
                    ]);
                    let mut response = Response::new(Body::from_stream(stream));
                    *response.status_mut() = StatusCode::OK;
                    response.headers_mut().insert(
                        header::CONTENT_TYPE,
                        HeaderValue::from_static("text/event-stream"),
                    );
                    response
                } else {
                    (
                        StatusCode::CREATED,
                        [(header::CONTENT_TYPE, "application/json")],
                        r#"{"choices":[{"message":{"role":"assistant","content":"ok"}}]}"#,
                    )
                        .into_response()
                }
            }),
        );

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (address, state)
}

async fn spawn_proxy(upstream: SocketAddr) -> SocketAddr {
    spawn_proxy_with_options(
        format!(
            "http://127.0.0.1:{}/inference/go/openai/v1",
            upstream.port()
        ),
        "test-key-123",
        None,
    )
    .await
    .0
}

async fn spawn_proxy_with_options(
    upstream_base: String,
    api_key: &str,
    max_body_bytes: Option<usize>,
) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut config = ProxyConfig::new(
        address.port(),
        upstream_base.parse().unwrap(),
        "opencode-go-bridge/1.0 (WorkBuddy)",
        true,
        Duration::from_secs(600),
        api_key,
    );
    if let Some(max_body_bytes) = max_body_bytes {
        config = config.with_max_body_bytes(max_body_bytes);
    }
    let server = tokio::spawn(async move {
        serve(listener, config).await.unwrap();
    });
    (address, server)
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap()
}

async fn send_raw_http(proxy: SocketAddr, request: String) -> String {
    let mut stream = TcpStream::connect(proxy).await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.write_all(request.as_bytes()))
        .await
        .expect("raw test write timed out");

    let mut buffer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut buffer))
        .await
        .expect("raw test read timed out");
    String::from_utf8_lossy(&buffer).into_owned()
}

async fn read_one_http_response(stream: &mut TcpStream) -> String {
    let mut response = Vec::new();
    let header_end = loop {
        let mut chunk = [0u8; 1024];
        let count = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk))
            .await
            .expect("raw test response head timed out")
            .expect("raw test response head read failed");
        assert!(count > 0, "connection closed before a response head");
        response.extend_from_slice(&chunk[..count]);
        if let Some(position) = response.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
    };

    let head = std::str::from_utf8(&response[..header_end]).unwrap();
    let content_length = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    while response.len() < header_end + content_length {
        let mut chunk = [0u8; 1024];
        let count = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk))
            .await
            .expect("raw test response body timed out")
            .expect("raw test response body read failed");
        assert!(count > 0, "connection closed before the response body");
        response.extend_from_slice(&chunk[..count]);
    }
    response.truncate(header_end + content_length);
    String::from_utf8_lossy(&response).into_owned()
}

fn raw_header_values(head: &str, name: &str) -> Vec<String> {
    head.lines()
        .skip(1)
        .filter_map(|line| {
            let (header_name, value) = line.split_once(':')?;
            header_name
                .eq_ignore_ascii_case(name)
                .then(|| value.trim().to_ascii_lowercase())
        })
        .collect()
}

async fn read_raw_http_head(stream: &mut TcpStream) -> (Vec<u8>, usize) {
    let mut response = Vec::new();
    let header_end = loop {
        let mut chunk = [0u8; 1024];
        let count = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk))
            .await
            .expect("raw test response head timed out")
            .expect("raw test response head read failed");
        assert!(count > 0, "connection closed before a response head");
        response.extend_from_slice(&chunk[..count]);
        if let Some(position) = response.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
    };
    (response, header_end)
}

async fn read_until_marker(stream: &mut TcpStream, marker: &[u8], max_bytes: usize) -> Vec<u8> {
    let mut response = Vec::new();
    loop {
        if response
            .windows(marker.len())
            .any(|window| window == marker)
        {
            return response;
        }
        assert!(
            response.len() < max_bytes,
            "raw test response exceeded {max_bytes} bytes before marker"
        );

        let mut chunk = [0u8; 1024];
        let count = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut chunk))
            .await
            .expect("raw test streaming response timed out")
            .expect("raw test streaming response read failed");
        assert!(count > 0, "stream closed before the response marker");
        response.extend_from_slice(&chunk[..count]);
    }
}

async fn spawn_disconnect_upstream() -> (SocketAddr, JoinHandle<bool>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream = tokio::spawn(async move {
        let (mut stream, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept())
            .await
            .expect("raw upstream accept timed out")
            .expect("raw upstream accept failed");
        let (request, header_end) = read_raw_http_head(&mut stream).await;
        let head = std::str::from_utf8(&request[..header_end]).unwrap();
        let content_length = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().unwrap())
            })
            .unwrap_or(0);
        let request_end = header_end + content_length;
        if request.len() < request_end {
            let mut body = vec![0u8; request_end - request.len()];
            tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut body))
                .await
                .expect("raw upstream request body timed out")
                .expect("raw upstream request body read failed");
        }

        let response = concat!(
            "HTTP/1.1 200 OK\r\n",
            "content-type: text/event-stream\r\n",
            "cache-control: no-cache\r\n",
            "transfer-encoding: chunked\r\n",
            "connection: close\r\n",
            "\r\n",
            "d\r\ndata: first\n\n\r\n"
        );
        tokio::time::timeout(
            Duration::from_secs(2),
            stream.write_all(response.as_bytes()),
        )
        .await
        .expect("raw upstream response write timed out")
        .expect("raw upstream response write failed");

        tokio::time::sleep(Duration::from_millis(50)).await;
        let follow_up = "d\r\ndata: after-drop\n\n\r\n";
        let _ = tokio::time::timeout(
            Duration::from_millis(500),
            stream.write_all(follow_up.as_bytes()),
        )
        .await;

        let mut probe = [0u8; 1];
        matches!(
            tokio::time::timeout(Duration::from_secs(2), stream.read(&mut probe)).await,
            Ok(Ok(0))
        )
    });
    (address, upstream)
}

async fn spawn_delayed_stream_upstream() -> (SocketAddr, oneshot::Receiver<()>, JoinHandle<bool>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (request_seen_sender, request_seen) = oneshot::channel();
    let upstream = tokio::spawn(async move {
        let (mut stream, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept())
            .await
            .expect("raw upstream accept timed out")
            .expect("raw upstream accept failed");
        let (request, header_end) = read_raw_http_head(&mut stream).await;
        let head = std::str::from_utf8(&request[..header_end]).unwrap();
        let content_length = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().unwrap())
            })
            .unwrap_or(0);
        let request_end = header_end + content_length;
        if request.len() < request_end {
            let mut body = vec![0u8; request_end - request.len()];
            tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut body))
                .await
                .expect("raw upstream request body timed out")
                .expect("raw upstream request body read failed");
        }
        let _ = request_seen_sender.send(());

        tokio::time::sleep(Duration::from_millis(150)).await;
        let response = concat!(
            "HTTP/1.1 200 OK\r\n",
            "content-type: text/event-stream\r\n",
            "cache-control: no-cache\r\n",
            "transfer-encoding: chunked\r\n",
            "connection: close\r\n",
            "\r\n",
            "d\r\ndata: first\n\n\r\n",
            "d\r\ndata: second\n\n\r\n"
        );
        tokio::time::timeout(
            Duration::from_secs(2),
            stream.write_all(response.as_bytes()),
        )
        .await
        .expect("raw delayed upstream response write timed out")
        .expect("raw delayed upstream response write failed");

        let mut probe = [0u8; 1];
        matches!(
            tokio::time::timeout(Duration::from_secs(2), stream.read(&mut probe)).await,
            Ok(Ok(0))
        )
    });
    (address, request_seen, upstream)
}

#[tokio::test]
async fn model_forwarding_logs_only_safe_request_details() {
    let (upstream, state) = spawn_upstream().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = listener.local_addr().unwrap();
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let log_lines = lines.clone();
    let config = ProxyConfig::new(
        proxy.port(),
        format!(
            "http://127.0.0.1:{}/inference/go/openai/v1",
            upstream.port()
        )
        .parse()
        .unwrap(),
        "opencode-go-bridge/1.0 (WorkBuddy)",
        true,
        Duration::from_secs(10),
        "configured-live-key-123456",
    )
    .with_log(Arc::new(move |line: &str| {
        log_lines.lock().unwrap().push(line.to_string());
    }));
    tokio::spawn(async move {
        serve(listener, config).await.unwrap();
    });

    let response = client()
        .get(format!("http://127.0.0.1:{}/v1/models", proxy.port()))
        .header("Authorization", "Bearer client-live-key-123456")
        .body("request-body-marker-123456")
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert!(state.take().method.is_some());
    let captured = lines.lock().unwrap().clone();
    let combined = captured.join("\n");
    let request_lines: Vec<_> = captured
        .iter()
        .filter(|line| {
            line.contains("method=GET")
                && line.contains("path=/v1/models")
                && line.contains("status=200")
        })
        .collect();
    assert_eq!(
        request_lines.len(),
        1,
        "forwarded request must have exactly one completion log line"
    );
    assert!(request_lines[0].contains("duration_ms="));
    assert!(!combined.contains("configured-live-key-123456"));
    assert!(!combined.contains("client-live-key-123456"));
    assert!(!combined.contains("request-body-marker-123456"));
    assert!(!combined.contains("x-opencode-session"));
}

#[tokio::test]
async fn local_404_logs_one_safe_request_line_with_status_and_duration() {
    let (upstream, _) = spawn_upstream().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = listener.local_addr().unwrap();
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let log_lines = lines.clone();
    let config = ProxyConfig::new(
        proxy.port(),
        format!(
            "http://127.0.0.1:{}/inference/go/openai/v1",
            upstream.port()
        )
        .parse()
        .unwrap(),
        "opencode-go-bridge/1.0 (WorkBuddy)",
        true,
        Duration::from_secs(10),
        "configured-live-key-123456",
    )
    .with_log(Arc::new(move |line: &str| {
        log_lines.lock().unwrap().push(line.to_string());
    }));
    let server = tokio::spawn(serve(listener, config));

    let response = client()
        .get(format!(
            "http://127.0.0.1:{}/v1/missing?api_key=local-error-query-secret",
            proxy.port()
        ))
        .header("Authorization", "Bearer local-error-header-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let log_line = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if let Some(line) = lines.lock().unwrap().iter().find(|line| {
                line.contains("method=GET")
                    && line.contains("path=/v1/missing")
                    && line.contains("status=404")
            }) {
                break line.clone();
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("local 404 was not logged");

    assert!(log_line.contains("duration_ms="));
    let matching_lines = lines
        .lock()
        .unwrap()
        .iter()
        .filter(|line| line.contains("method=GET") && line.contains("path=/v1/missing"))
        .count();
    assert_eq!(matching_lines, 1, "local error request must be logged once");
    let combined = lines.lock().unwrap().join("\n");
    assert!(!combined.contains("local-error-query-secret"));
    assert!(!combined.contains("local-error-header-secret"));

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn oversized_header_preflight_logs_one_safe_request_line() {
    let (upstream, _) = spawn_upstream().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = listener.local_addr().unwrap();
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let log_lines = lines.clone();
    let config = ProxyConfig::new(
        proxy.port(),
        format!(
            "http://127.0.0.1:{}/inference/go/openai/v1",
            upstream.port()
        )
        .parse()
        .unwrap(),
        "opencode-go-bridge/1.0 (WorkBuddy)",
        true,
        Duration::from_secs(10),
        "configured-live-key-123456",
    )
    .with_log(Arc::new(move |line: &str| {
        log_lines.lock().unwrap().push(line.to_string());
    }));
    let server = tokio::spawn(serve(listener, config));
    let header_marker = "oversized-header-log-marker";
    let request = format!(
        "GET /health?api_key=oversized-query-secret HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nX-Header-Probe: {header_marker}-{}\r\n\r\n",
        proxy.port(),
        "a".repeat(MAX_HEADER_BYTES)
    );

    let response = send_raw_http(proxy, request).await;
    assert!(response.starts_with("HTTP/1.1 400"), "got: {response}");

    let log_line = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if let Some(line) = lines.lock().unwrap().iter().find(|line| {
                line.contains("method=GET")
                    && line.contains("path=/health")
                    && line.contains("status=400")
            }) {
                break line.clone();
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("oversized header 400 was not logged");
    assert!(log_line.contains("duration_ms="));
    let combined = lines.lock().unwrap().join("\n");
    assert!(!combined.contains("oversized-query-secret"));
    assert!(!combined.contains(header_marker));

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn hyper_connection_errors_are_logged_without_values() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let log_lines = lines.clone();
    let config = ProxyConfig::new(
        address.port(),
        "https://opencode.ai/inference/go/openai/v1"
            .parse()
            .unwrap(),
        "opencode-go-bridge/1.0 (WorkBuddy)",
        true,
        Duration::from_secs(1),
        "configured-live-key-123456",
    )
    .with_log(Arc::new(move |line: &str| {
        log_lines.lock().unwrap().push(line.to_string());
    }));
    let server = tokio::spawn(serve(listener, config));
    let malformed_value = "connection-error-value-marker";
    let request = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nContent-Length: {malformed_value}\r\n\r\n",
        address.port()
    );

    let _ = send_raw_http(address, request).await;
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if lines
                .lock()
                .unwrap()
                .iter()
                .any(|line| line.contains("connection error"))
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("Hyper connection error was not logged");

    let combined = lines.lock().unwrap().join("\n");
    assert!(combined.contains("connection error"));
    assert!(!combined.contains(malformed_value));
    assert!(!combined.contains("configured-live-key-123456"));
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn health_is_local_for_root_and_health() {
    let (upstream, state) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let client = client();

    for path in ["/", "/health"] {
        let response = client
            .get(format!("http://127.0.0.1:{}{}", proxy.port(), path))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.text().await.unwrap(),
            r#"{"ok":true,"bridge":"opencode-go"}"#
        );
    }
    assert!(
        state.take().method.is_none(),
        "health must never hit upstream"
    );
}

#[tokio::test]
async fn models_forwarding_preserves_query_and_controlled_headers() {
    let (upstream, state) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let client = client();

    let response = client
        .get(format!(
            "http://127.0.0.1:{}/v1/models?limit=10",
            proxy.port()
        ))
        .header("Accept", "application/json")
        .header("Authorization", "Bearer client-fake")
        .header("X-Client-Junk", "must-be-dropped")
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let payload: serde_json::Value = response.json().await.unwrap();
    assert_eq!(payload["object"], "list");
    assert_eq!(payload["data"][0]["id"], "model-a");
    let recorded = state.take();
    assert_eq!(recorded.method.as_deref(), Some("GET"));
    assert_eq!(
        recorded.path.as_deref(),
        Some("/inference/go/openai/v1/models?limit=10")
    );
    assert_eq!(
        recorded.headers.get("authorization").map(String::as_str),
        Some("Bearer test-key-123")
    );
    assert_eq!(
        recorded.headers.get("user-agent").map(String::as_str),
        Some("opencode-go-bridge/1.0 (WorkBuddy)")
    );
    assert_eq!(
        recorded.headers.get("accept").map(String::as_str),
        Some("application/json")
    );
    assert_eq!(
        recorded.headers.get("content-type").map(String::as_str),
        Some("application/json")
    );
    assert!(!recorded.headers.contains_key("x-client-junk"));
    assert!(!recorded.headers.contains_key("x-opencode-session"));
}

#[tokio::test]
async fn known_paths_with_wrong_methods_get_bridge_status_and_non_head_json() {
    let (upstream, state) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let client = client();
    let cases = [
        ("/", Method::POST),
        ("/health", Method::POST),
        ("/v1/models", Method::POST),
        ("/v1/models", Method::HEAD),
        ("/v1/chat/completions", Method::GET),
    ];

    for (path, method) in cases {
        let response = client
            .request(
                method.clone(),
                format!("http://127.0.0.1:{}{}", proxy.port(), path),
            )
            .send()
            .await
            .unwrap();

        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "case: {method} {path}"
        );
        assert_eq!(
            response.headers().get("content-type").unwrap(),
            "application/json"
        );
        if method == Method::HEAD {
            // HEAD responses suppress bodies by protocol; status is the complete
            // bridge-error contract for this case.
            let body = response.bytes().await.unwrap();
            assert!(body.is_empty(), "HEAD bridge error must not include a body");
        } else {
            let payload: serde_json::Value = response.json().await.unwrap();
            assert_eq!(payload["error"]["type"], "bridge_error");
        }
    }
    assert!(
        state.take().method.is_none(),
        "wrong methods must never hit upstream"
    );
}

#[tokio::test]
async fn port_in_use_returns_port_in_use_error() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let config = ProxyConfig::new(
        address.port(),
        "https://opencode.ai/inference/go/openai/v1"
            .parse()
            .unwrap(),
        "opencode-go-bridge/1.0 (WorkBuddy)",
        true,
        Duration::from_secs(1),
        "test-key-123",
    );

    let error = bind_and_serve(config).await.unwrap_err();

    assert!(matches!(
        error,
        ServeError::PortInUse { port } if port == address.port()
    ));
    assert_eq!(
        error.to_string(),
        format!("端口 {} 已被占用，代理未启动", address.port())
    );
}

#[tokio::test]
async fn aborting_serve_releases_listener_port_promptly() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let config = ProxyConfig::new(
        address.port(),
        "https://opencode.ai/inference/go/openai/v1"
            .parse()
            .unwrap(),
        "opencode-go-bridge/1.0 (WorkBuddy)",
        true,
        Duration::from_secs(1),
        "test-key-123",
    );
    let server = tokio::spawn(serve(listener, config));

    let request = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        address.port()
    );
    let response = send_raw_http(address, request).await;
    assert!(response.starts_with("HTTP/1.1 200"), "got: {response}");

    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());

    let rebound = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            match TcpListener::bind(address).await {
                Ok(listener) => break listener,
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(error) => panic!("unexpected rebind error: {error}"),
            }
        }
    })
    .await
    .expect("aborting serve must release the listener port promptly");
    drop(rebound);
}

#[tokio::test]
async fn aborting_serve_closes_active_streaming_upstream_and_releases_port() {
    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_address = upstream_listener.local_addr().unwrap();
    let (response_started, response_started_rx) = oneshot::channel();
    let mut upstream = tokio::spawn(async move {
        let (mut stream, _) = upstream_listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut chunk = [0u8; 1024];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            let count = stream.read(&mut chunk).await.unwrap();
            assert!(count > 0, "proxy closed before sending the request head");
            request.extend_from_slice(&chunk[..count]);
        }

        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\ndata: active\n\n",
            )
            .await
            .unwrap();
        response_started.send(()).unwrap();

        let saw_eof = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match stream.read(&mut chunk).await {
                    Ok(0) | Err(_) => break true,
                    Ok(_) => {}
                }
            }
        })
        .await
        .unwrap_or(false);
        saw_eof
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let config = ProxyConfig::new(
        address.port(),
        format!("http://{upstream_address}/inference/go/openai/v1")
            .parse()
            .unwrap(),
        "opencode-go-bridge/1.0 (WorkBuddy)",
        true,
        Duration::from_secs(600),
        "test-key-123",
    );
    let server = tokio::spawn(serve(listener, config));

    let response = client()
        .post(format!(
            "http://127.0.0.1:{}/v1/chat/completions",
            address.port()
        ))
        .json(&serde_json::json!({
            "model": "deepseek-v4.1-flash",
            "messages": [{"role": "user", "content": "keep this stream active"}],
            "stream": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    response_started_rx.await.unwrap();
    let mut response_body = response.bytes_stream();
    let first_chunk = tokio::time::timeout(Duration::from_secs(2), response_body.next())
        .await
        .expect("proxy did not forward the first streamed chunk")
        .expect("stream ended before the first chunk")
        .unwrap();
    assert_eq!(&first_chunk[..], b"data: active\n\n");

    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());

    let upstream_result = tokio::time::timeout(Duration::from_secs(2), &mut upstream).await;
    match upstream_result {
        Ok(Ok(true)) => {}
        Ok(Ok(false)) => panic!("upstream did not observe EOF within 2s after serve abort"),
        Ok(Err(error)) => panic!("upstream task failed: {error}"),
        Err(_) => {
            upstream.abort();
            panic!("upstream did not observe EOF within 2s after serve abort");
        }
    }

    let rebound = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            match TcpListener::bind(address).await {
                Ok(listener) => break listener,
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(error) => panic!("unexpected rebind error: {error}"),
            }
        }
    })
    .await
    .expect("aborting serve must release the listener port promptly");
    drop(rebound);
    drop(response_body);
}

#[tokio::test]
async fn chat_forwarding_injects_golden_session_and_body_bytes() {
    let (upstream, state) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let client = client();

    let body = serde_json::json!({
        "model": "deepseek-v4.1-flash",
        "messages": [
            {"role": "system", "content": "You are a helpful assistant."},
            {"role": "user", "content": "hello"}
        ],
        "stream": false
    });
    let response = client
        .post(format!(
            "http://127.0.0.1:{}/v1/chat/completions",
            proxy.port()
        ))
        .header("Accept", "application/json")
        .json(&body)
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::CREATED);
    let recorded = state.take();
    assert_eq!(recorded.method.as_deref(), Some("POST"));
    assert_eq!(
        recorded.path.as_deref(),
        Some("/inference/go/openai/v1/chat/completions")
    );
    assert_eq!(
        recorded
            .headers
            .get("x-opencode-session")
            .map(String::as_str),
        Some(session_id_for_body(&serde_json::to_vec(&body).unwrap()).as_str())
    );
    assert_eq!(
        recorded.body.as_deref(),
        Some(&serde_json::to_vec(&body).unwrap()[..])
    );
}

#[tokio::test]
async fn oversized_chat_body_returns_413_without_calling_upstream() {
    const BODY_LIMIT: usize = 16;

    let (upstream, state) = spawn_upstream().await;
    let (proxy, server) = spawn_proxy_with_options(
        format!(
            "http://127.0.0.1:{}/inference/go/openai/v1",
            upstream.port()
        ),
        "test-key-123",
        Some(BODY_LIMIT),
    )
    .await;

    let response = client()
        .post(format!(
            "http://127.0.0.1:{}/v1/chat/completions",
            proxy.port()
        ))
        .header("Content-Type", "application/json")
        .body("body-larger-than-limit")
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        response.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/json"
    );
    let payload: serde_json::Value = response.json().await.unwrap();
    assert_eq!(payload["error"]["type"], "bridge_error");
    assert_eq!(
        payload["error"]["message"],
        format!("request body exceeds {BODY_LIMIT} byte limit")
    );
    assert!(
        state.take().method.is_none(),
        "oversized request must not reach upstream"
    );

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn streaming_request_is_relayed_incrementally() {
    let (upstream, state) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let client = client();

    let body = serde_json::json!({
        "model": "deepseek-v4.1-flash",
        "messages": [{"role": "user", "content": "stream please"}],
        "stream": true
    });
    let response = client
        .post(format!(
            "http://127.0.0.1:{}/v1/chat/completions",
            proxy.port()
        ))
        .json(&body)
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get("content-type").unwrap(),
        "text/event-stream"
    );
    let text = response.text().await.unwrap();
    assert_eq!(text, "data: one\n\ndata: two\n\n");

    let recorded = state.take();
    assert!(recorded.headers.contains_key("x-opencode-session"));
}

#[tokio::test]
async fn streaming_raw_response_sends_connection_close_and_preserves_sse() {
    let (upstream, _) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let body = serde_json::to_vec(&serde_json::json!({
        "model": "deepseek-v4.1-flash",
        "messages": [{"role": "user", "content": "raw stream please"}],
        "stream": true
    }))
    .unwrap();
    let request_head = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        proxy.port(),
        body.len()
    );
    let mut request = request_head.into_bytes();
    request.extend_from_slice(&body);

    let mut stream = TcpStream::connect(proxy).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), stream.write_all(&request))
        .await
        .expect("raw streaming request write timed out")
        .expect("raw streaming request write failed");

    let (mut response, header_end) = read_raw_http_head(&mut stream).await;
    let head = std::str::from_utf8(&response[..header_end]).unwrap();

    assert!(head.starts_with("HTTP/1.1 200"), "got headers: {head}");
    assert_eq!(
        raw_header_values(head, "connection"),
        ["close"],
        "got headers: {head}"
    );
    assert_eq!(
        raw_header_values(head, "content-type"),
        ["text/event-stream"],
        "got headers: {head}"
    );
    assert_eq!(
        raw_header_values(head, "cache-control"),
        ["no-cache"],
        "got headers: {head}"
    );

    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
        .await
        .expect("raw streaming response body timed out")
        .expect("raw streaming response body read failed");
    let response = String::from_utf8_lossy(&response);
    assert!(
        response.contains("data: one\n\n"),
        "first streamed chunk missing: {response}"
    );
    assert!(
        response.contains("data: two\n\n"),
        "second streamed chunk missing: {response}"
    );
}

#[tokio::test]
async fn client_write_half_close_receives_full_stream() {
    let (upstream, _) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let body = serde_json::to_vec(&serde_json::json!({
        "model": "deepseek-v4.1-flash",
        "messages": [{"role": "user", "content": "half-close stream please"}],
        "stream": true
    }))
    .unwrap();
    let request_head = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        proxy.port(),
        body.len()
    );
    let mut request = request_head.into_bytes();
    request.extend_from_slice(&body);

    let mut stream = TcpStream::connect(proxy).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), stream.write_all(&request))
        .await
        .expect("raw half-close request write timed out")
        .expect("raw half-close request write failed");
    stream
        .shutdown()
        .await
        .expect("raw half-close shutdown failed");

    let (mut response, header_end) = read_raw_http_head(&mut stream).await;
    let head = std::str::from_utf8(&response[..header_end]).unwrap();
    assert!(head.starts_with("HTTP/1.1 200"), "got headers: {head}");

    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
        .await
        .expect("raw half-close response body timed out")
        .expect("raw half-close response body read failed");
    let response = String::from_utf8_lossy(&response);
    assert!(
        response.contains("data: one\n\n"),
        "first streamed chunk missing after half-close: {response}"
    );
    assert!(
        response.contains("data: two\n\n"),
        "second streamed chunk missing after half-close: {response}"
    );
}

#[tokio::test]
async fn client_disconnect_closes_upstream_stream_on_every_retry() {
    for iteration in 0..10 {
        let (upstream, upstream_task) = spawn_disconnect_upstream().await;
        let (proxy, server) = spawn_proxy_with_options(
            format!(
                "http://127.0.0.1:{}/inference/go/openai/v1",
                upstream.port()
            ),
            "test-key-123",
            None,
        )
        .await;
        let body = serde_json::to_vec(&serde_json::json!({
            "model": "deepseek-v4.1-flash",
            "messages": [{"role": "user", "content": "disconnect stream please"}],
            "stream": true
        }))
        .unwrap();
        let request_head = format!(
            "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            proxy.port(),
            body.len()
        );
        let mut request = request_head.into_bytes();
        request.extend_from_slice(&body);

        let mut downstream =
            tokio::time::timeout(Duration::from_secs(2), TcpStream::connect(proxy))
                .await
                .expect("raw downstream connect timed out")
                .expect("raw downstream connect failed");
        tokio::time::timeout(Duration::from_secs(2), downstream.write_all(&request))
            .await
            .expect("raw downstream request write timed out")
            .expect("raw downstream request write failed");
        let response = read_until_marker(&mut downstream, b"data: first\n\n", 16 * 1024).await;
        let response = String::from_utf8_lossy(&response);
        assert!(
            response.starts_with("HTTP/1.1 200"),
            "iteration {iteration} got: {response}"
        );
        assert!(
            response.contains("content-type: text/event-stream"),
            "iteration {iteration} got: {response}"
        );
        drop(downstream);

        let saw_eof = tokio::time::timeout(Duration::from_secs(3), upstream_task)
            .await
            .unwrap_or_else(|_| panic!("iteration {iteration}: upstream task timed out"))
            .expect("raw upstream task panicked");
        assert!(
            saw_eof,
            "iteration {iteration}: upstream did not observe EOF within 2s"
        );

        server.abort();
        let _ = server.await;
    }
}

#[tokio::test]
async fn client_drop_before_upstream_headers_still_cancels_delayed_stream() {
    let (upstream, request_seen, upstream_task) = spawn_delayed_stream_upstream().await;
    let (proxy, server) = spawn_proxy_with_options(
        format!(
            "http://127.0.0.1:{}/inference/go/openai/v1",
            upstream.port()
        ),
        "test-key-123",
        None,
    )
    .await;
    let body = serde_json::to_vec(&serde_json::json!({
        "model": "deepseek-v4.1-flash",
        "messages": [{"role": "user", "content": "drop before headers"}],
        "stream": true
    }))
    .unwrap();
    let request_head = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        proxy.port(),
        body.len()
    );
    let mut request = request_head.into_bytes();
    request.extend_from_slice(&body);

    let mut downstream = TcpStream::connect(proxy).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), downstream.write_all(&request))
        .await
        .expect("raw downstream request write timed out")
        .expect("raw downstream request write failed");
    tokio::time::timeout(Duration::from_secs(2), request_seen)
        .await
        .expect("upstream did not receive the request before the client dropped")
        .expect("upstream request observation channel closed");
    drop(downstream);

    let saw_eof = tokio::time::timeout(Duration::from_secs(3), upstream_task)
        .await
        .expect("delayed upstream task timed out")
        .expect("delayed upstream task panicked");
    assert!(
        saw_eof,
        "upstream did not observe EOF within 2s after the proxy response write failed"
    );

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn non_stream_raw_response_keeps_content_length_without_connection_close() {
    let (upstream, _) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let body = serde_json::to_vec(&serde_json::json!({
        "model": "deepseek-v4.1-flash",
        "messages": [{"role": "user", "content": "non-stream please"}],
        "stream": false
    }))
    .unwrap();
    let request_head = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        proxy.port(),
        body.len()
    );
    let mut request = request_head.into_bytes();
    request.extend_from_slice(&body);

    let mut stream = TcpStream::connect(proxy).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), stream.write_all(&request))
        .await
        .expect("raw non-stream request write timed out")
        .expect("raw non-stream request write failed");

    let (response, header_end) = read_raw_http_head(&mut stream).await;
    let head = std::str::from_utf8(&response[..header_end]).unwrap();

    assert!(head.starts_with("HTTP/1.1 201"), "got headers: {head}");
    assert_eq!(
        raw_header_values(head, "connection"),
        Vec::<String>::new(),
        "got headers: {head}"
    );
    assert_eq!(
        raw_header_values(head, "content-type"),
        ["application/json"],
        "got headers: {head}"
    );
    assert_eq!(
        raw_header_values(head, "content-length"),
        ["61"],
        "got headers: {head}"
    );
}

#[tokio::test]
async fn unknown_paths_get_bridge_error_json() {
    let (upstream, _) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let response = client()
        .get(format!("http://127.0.0.1:{}/v1/other", proxy.port()))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let payload: serde_json::Value = response.json().await.unwrap();
    assert_eq!(payload["error"]["type"], "bridge_error");
}

#[tokio::test]
async fn upstream_authorization_failure_passes_through() {
    let (upstream, state) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let response = client()
        .get(format!(
            "http://127.0.0.1:{}/v1/models?fail=1",
            proxy.port()
        ))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let payload: serde_json::Value = response.json().await.unwrap();
    assert_eq!(payload["error"]["type"], "upstream_error");
    assert!(
        state.take().method.is_some(),
        "failure must come from upstream"
    );
}

#[tokio::test]
async fn closed_upstream_returns_502_bridge_error_without_api_key() {
    const API_KEY: &str = "configured-live-key-123456";
    const QUERY_MARKER_SECRET: &str = "query-marker-secret";

    let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_upstream = closed_listener.local_addr().unwrap();
    drop(closed_listener);

    let (proxy, server) = spawn_proxy_with_options(
        format!(
            "http://127.0.0.1:{}/inference/go/openai/v1",
            closed_upstream.port()
        ),
        API_KEY,
        None,
    )
    .await;

    let response = client()
        .get(format!(
            "http://127.0.0.1:{}/v1/models?api_key={QUERY_MARKER_SECRET}",
            proxy.port()
        ))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        response.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/json"
    );
    let body = response.text().await.unwrap();
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(payload["error"]["type"], "bridge_error");
    assert!(
        !body.contains(API_KEY),
        "response leaked configured API key"
    );
    assert!(
        !body.contains(QUERY_MARKER_SECRET),
        "response leaked opaque query value"
    );

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn closed_upstream_returns_502_bridge_error_without_arbitrary_query_url() {
    const OPAQUE_QUERY_VALUE: &str = "opaque-marker-secret";

    let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_upstream = closed_listener.local_addr().unwrap();
    drop(closed_listener);
    let upstream_base = format!(
        "http://127.0.0.1:{}/inference/go/openai/v1",
        closed_upstream.port()
    );
    let full_upstream_url = format!("{upstream_base}/models?q={OPAQUE_QUERY_VALUE}");

    let (proxy, server) = spawn_proxy_with_options(upstream_base, "test-key-123", None).await;
    let response = client()
        .get(format!(
            "http://127.0.0.1:{}/v1/models?q={OPAQUE_QUERY_VALUE}",
            proxy.port()
        ))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let body = response.text().await.unwrap();
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(payload["error"]["type"], "bridge_error");
    assert_eq!(payload["error"]["message"], "upstream request failed");
    assert!(
        !body.contains(OPAQUE_QUERY_VALUE),
        "response leaked non-credential query value"
    );
    assert!(
        !body.contains(&full_upstream_url),
        "response leaked the full upstream URL"
    );

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn chunked_request_is_rejected_with_411() {
    let (upstream, _) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;

    let mut stream = TcpStream::connect(proxy).await.unwrap();
    let raw = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
        proxy.port()
    );
    stream.write_all(raw.as_bytes()).await.unwrap();
    let mut buffer = Vec::new();
    stream.read_to_end(&mut buffer).await.unwrap();
    let text = String::from_utf8_lossy(&buffer);

    assert!(text.starts_with("HTTP/1.1 411"), "got: {text}");
    assert!(text.contains("bridge_error"));
}

#[tokio::test]
async fn sequential_second_request_on_reused_connection_is_not_served() {
    let (upstream, _) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let mut stream = TcpStream::connect(proxy).await.unwrap();
    let first = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
        proxy.port()
    );
    stream.write_all(first.as_bytes()).await.unwrap();

    let first_response = read_one_http_response(&mut stream).await;
    assert!(
        first_response.starts_with("HTTP/1.1 200"),
        "got: {first_response}"
    );

    let second = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        proxy.port()
    );
    let _ = stream.write_all(second.as_bytes()).await;
    let mut remainder = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut remainder))
        .await
        .expect("connection stayed open after the first response");
    if let Err(error) = read {
        assert!(
            matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
            ),
            "unexpected read error after first response: {error:?}"
        );
    }
    let remainder = String::from_utf8_lossy(&remainder);

    assert!(
        !remainder.contains("HTTP/1.1"),
        "second request was served: {remainder}"
    );
}

#[tokio::test]
async fn pipelined_second_request_is_ignored_after_first_response() {
    let (upstream, state) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let request = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n\
         GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        proxy.port(),
        proxy.port()
    );

    let response = send_raw_http(proxy, request).await;

    assert_eq!(
        response.matches("HTTP/1.1 ").count(),
        1,
        "pipelined request produced multiple responses: {response}"
    );
    assert!(response.starts_with("HTTP/1.1 200"), "got: {response}");
    assert!(
        state.take().method.is_none(),
        "pipelined request reached upstream"
    );
}

#[tokio::test]
async fn split_request_body_is_read_after_prefetched_head() {
    let (upstream, state) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let body = serde_json::to_vec(&serde_json::json!({
        "model": "deepseek-v4.1-flash",
        "messages": [{"role": "user", "content": "split-body-marker-".repeat(1024)}],
        "stream": false
    }))
    .unwrap();
    let head = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nContent-Length: {}\r\nContent-Type: application/json\r\n\r\n",
        proxy.port(),
        body.len()
    );
    let split = head.len() + 1024;
    let mut request = head.into_bytes();
    request.extend_from_slice(&body);

    let mut stream = TcpStream::connect(proxy).await.unwrap();
    stream.write_all(&request[..split]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(25)).await;
    stream.write_all(&request[split..]).await.unwrap();

    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
        .await
        .expect("split request response timed out")
        .unwrap();
    let response = String::from_utf8_lossy(&response);
    let recorded = state.take();
    assert!(
        response.starts_with("HTTP/1.1 201"),
        "got: {response}; upstream: {recorded:?}"
    );
    assert_eq!(recorded.body.as_deref(), Some(body.as_slice()));
}

#[tokio::test]
async fn request_header_limit_allows_regular_raw_request() {
    let (upstream, _) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let request = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        proxy.port()
    );

    let response = send_raw_http(proxy, request).await;

    assert!(response.starts_with("HTTP/1.1 200"), "got: {response}");
    assert!(response.contains(r#"{"ok":true,"bridge":"opencode-go"}"#));
}

#[tokio::test]
async fn slow_header_preflight_does_not_block_other_connections() {
    let (upstream, _) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let mut slow_client = TcpStream::connect(proxy).await.unwrap();
    slow_client
        .write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n")
        .await
        .unwrap();

    let request = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        proxy.port()
    );
    let response = tokio::time::timeout(Duration::from_secs(2), send_raw_http(proxy, request))
        .await
        .expect("a partial request must not block another connection");

    assert!(response.starts_with("HTTP/1.1 200"), "got: {response}");
}

#[tokio::test]
async fn preflight_admission_bounds_slow_clients_to_64() {
    let (upstream, _) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let mut slow_clients = Vec::new();
    for index in 0..64 {
        let mut client = TcpStream::connect(proxy).await.unwrap();
        client
            .write_all(
                format!(
                    "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Slow-{index}:",
                    proxy.port()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        slow_clients.push(client);
    }
    tokio::time::sleep(Duration::from_millis(100)).await;

    let mut queued = TcpStream::connect(proxy).await.unwrap();
    let request = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        proxy.port()
    );
    queued.write_all(request.as_bytes()).await.unwrap();
    let mut early_response = Vec::new();
    let early = tokio::time::timeout(
        Duration::from_millis(150),
        queued.read_to_end(&mut early_response),
    )
    .await;
    assert!(
        early.is_err(),
        "the 65th preflight was admitted while all 64 slots were occupied"
    );

    slow_clients[0].write_all(b" active\r\n\r\n").await.unwrap();
    let response = read_one_http_response(&mut queued).await;
    assert!(
        response.starts_with("HTTP/1.1 200"),
        "queued request was not admitted after capacity became available, got: {response}"
    );
}

#[tokio::test]
async fn request_header_limit_allows_headers_below_limit() {
    let (upstream, _) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let value = format!("below-limit-marker-{}", "a".repeat(MAX_HEADER_BYTES - 1024));
    let request = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nX-Header-Probe: {value}\r\n\r\n",
        proxy.port()
    );

    let response = send_raw_http(proxy, request).await;

    assert!(response.starts_with("HTTP/1.1 200"), "got: {response}");
    assert!(!response.contains("bridge_error"));
}

#[tokio::test]
async fn request_header_limit_accepts_long_request_line_with_large_headers() {
    let (upstream, _) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let header_value = format!("near-limit-marker-{}", "a".repeat(60 * 1024));
    let request_line_prefix = "GET /health?probe=";
    let request_line_suffix = " HTTP/1.1";
    let request_line_len = 65_000;
    let query_len = request_line_len - request_line_prefix.len() - request_line_suffix.len();
    let request = format!(
        "{request_line_prefix}{}{request_line_suffix}\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nX-Header-Probe: {header_value}\r\n\r\n",
        "q".repeat(query_len),
        proxy.port()
    );
    assert!(
        request.lines().next().unwrap().len() == request_line_len,
        "test request line must stay below Hyper's 65,534-byte ceiling"
    );

    let response = send_raw_http(proxy, request).await;

    assert!(
        response.starts_with("HTTP/1.1 200"),
        "long request line plus sub-limit headers must not be rejected as oversized headers, got: {response}"
    );
    assert!(response.contains(r#"{"ok":true,"bridge":"opencode-go"}"#));
}

#[tokio::test]
async fn request_header_limit_rejects_oversized_header_without_echo() {
    let (upstream, _) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let marker = "oversized-header-value-marker";
    let value = format!("{marker}-{}", "a".repeat(MAX_HEADER_BYTES));
    for path in ["/health", "/v1/not-a-route"] {
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nX-Header-Probe: {value}\r\n\r\n",
            proxy.port()
        );
        let response = send_raw_http(proxy, request).await;

        assert!(
            !response.contains(marker),
            "oversized header value must not be echoed for {path}"
        );
        let (head, body) = response
            .split_once("\r\n\r\n")
            .unwrap_or_else(|| panic!("missing response body for {path}: {response}"));
        assert!(
            head.starts_with("HTTP/1.1 400"),
            "got head for {path}: {head}"
        );
        assert!(
            head.to_ascii_lowercase()
                .contains("content-type: application/json"),
            "got head for {path}: {head}"
        );
        let payload: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(payload["error"]["type"], "bridge_error");
        assert_eq!(
            payload["error"]["message"],
            format!("request headers exceed {MAX_HEADER_BYTES} byte limit")
        );
    }
}

#[tokio::test]
async fn request_header_limit_preempts_hyper_header_count_limit() {
    let (upstream, _) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let mut headers = String::new();
    for index in 0..101 {
        headers.push_str(&format!("X-Probe-{index:03}: {}\r\n", "a".repeat(640)));
    }
    let request = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n{headers}\r\n",
        proxy.port()
    );

    let response = send_raw_http(proxy, request).await;

    assert!(
        response.starts_with("HTTP/1.1 400"),
        "expected bridge 400 instead of Hyper 431, got: {response}"
    );
    let (head, body) = response
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("missing response body: {response}"));
    assert!(
        head.to_ascii_lowercase()
            .contains("content-type: application/json"),
        "got head: {head}"
    );
    let payload: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(payload["error"]["type"], "bridge_error");
    assert_eq!(
        payload["error"]["message"],
        format!("request headers exceed {MAX_HEADER_BYTES} byte limit")
    );
}

#[tokio::test]
async fn request_header_limit_allows_tiny_headers_above_hyper_default_count() {
    let (upstream, _) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let mut headers = String::new();
    for index in 0..101 {
        headers.push_str(&format!("X-Probe-{index:03}: x\r\n"));
    }
    let request = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n{headers}\r\n",
        proxy.port()
    );

    let response = send_raw_http(proxy, request).await;

    assert!(
        response.starts_with("HTTP/1.1 200"),
        "101 tiny headers are well below the byte limit and should reach /health, got: {response}"
    );
    assert!(response.contains(r#"{"ok":true,"bridge":"opencode-go"}"#));
}

#[tokio::test]
async fn request_header_limit_preempts_hyper_buffer_limit() {
    let (upstream, _) = spawn_upstream().await;
    let proxy = spawn_proxy(upstream).await;
    let marker = "hyper-buffer-limit-marker";
    let request = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nX-Huge-Probe: {marker}-{}\r\n\r\n",
        proxy.port(),
        "a".repeat(512 * 1024)
    );

    let response = send_raw_http(proxy, request).await;

    assert!(
        !response.contains(marker),
        "oversized header value must not be echoed"
    );
    assert!(
        response.starts_with("HTTP/1.1 400"),
        "expected bridge 400 instead of Hyper 431, got: {response}"
    );
    let (_, body) = response
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("missing response body: {response}"));
    let payload: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(payload["error"]["type"], "bridge_error");
    assert_eq!(
        payload["error"]["message"],
        format!("request headers exceed {MAX_HEADER_BYTES} byte limit")
    );
}

#[test]
fn header_size_helper_enforces_exact_request_limit_boundary() {
    let measure_value = |value_len| header_bytes([("x-test", vec![b'a'; value_len])]);
    let below = measure_value(MAX_HEADER_BYTES - 11);
    let at = measure_value(MAX_HEADER_BYTES - 10);
    let above = measure_value(MAX_HEADER_BYTES - 9);

    assert_eq!(below, MAX_HEADER_BYTES - 1);
    assert_eq!(at, MAX_HEADER_BYTES);
    assert_eq!(above, MAX_HEADER_BYTES + 1);
    assert!(within_header_limit(below));
    assert!(within_header_limit(at));
    assert!(!within_header_limit(above));
}
