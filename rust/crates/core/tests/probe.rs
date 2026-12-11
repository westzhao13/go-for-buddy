#[cfg(unix)]
use std::collections::BTreeMap;
use std::{
    fs,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::{
    body::Body,
    extract::State,
    http::{header, Request, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Router,
};
use goforbuddy_core::{
    models::ModelInfo,
    probe::{
        translate_reason, ProbeCache, ProbeClient, ProbeConfig, ProbeError, ProbeResult,
        ProgressCallback,
    },
    provider::{ProviderKind, ProviderProfile},
    redact::Redactor,
};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};

#[derive(Clone)]
struct TestReply {
    status: StatusCode,
    body: String,
    delay: Duration,
}

impl TestReply {
    fn json(status: StatusCode, body: Value) -> Self {
        Self::raw(status, body.to_string())
    }

    fn raw(status: StatusCode, body: impl Into<String>) -> Self {
        Self {
            status,
            body: body.into(),
            delay: Duration::ZERO,
        }
    }

    fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

#[derive(Debug)]
struct CapturedRequest {
    method: String,
    path: String,
    content_type: Option<String>,
    body: Value,
}

struct ServerState {
    reply: TestReply,
    requests: Mutex<Vec<CapturedRequest>>,
    active: AtomicUsize,
    max_active: AtomicUsize,
}

struct TestServer {
    base_url: String,
    state: Arc<ServerState>,
    task: JoinHandle<()>,
}

impl TestServer {
    fn requests(&self) -> Vec<CapturedRequest> {
        let requests = self.state.requests.lock().unwrap();
        requests
            .iter()
            .map(|request| CapturedRequest {
                method: request.method.clone(),
                path: request.path.clone(),
                content_type: request.content_type.clone(),
                body: request.body.clone(),
            })
            .collect()
    }

    fn max_active(&self) -> usize {
        self.state.max_active.load(Ordering::SeqCst)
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
        active: AtomicUsize::new(0),
        max_active: AtomicUsize::new(0),
    });
    let app = Router::new()
        .route("/v1/chat/completions", post(handle_probe))
        .with_state(Arc::clone(&state));
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    TestServer {
        base_url: format!("http://127.0.0.1:{}/v1", address.port()),
        state,
        task,
    }
}

async fn handle_probe(State(state): State<Arc<ServerState>>, request: Request<Body>) -> Response {
    let active = state.active.fetch_add(1, Ordering::SeqCst) + 1;
    state.max_active.fetch_max(active, Ordering::SeqCst);
    let (parts, body) = request.into_parts();
    let body = axum::body::to_bytes(body, 1024 * 1024).await.unwrap();
    let body = serde_json::from_slice(&body).unwrap();
    let content_type = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    state.requests.lock().unwrap().push(CapturedRequest {
        method: parts.method.to_string(),
        path: parts.uri.path().to_string(),
        content_type,
        body,
    });

    if !state.reply.delay.is_zero() {
        tokio::time::sleep(state.reply.delay).await;
    }
    state.active.fetch_sub(1, Ordering::SeqCst);
    (
        state.reply.status,
        [(header::CONTENT_TYPE, "application/json")],
        state.reply.body.clone(),
    )
        .into_response()
}

fn profile(_base_url: &str) -> ProviderProfile {
    ProviderProfile {
        id: "provider-a".to_string(),
        kind: ProviderKind::Custom,
        name: "Probe Profile".to_string(),
        vendor: "Test".to_string(),
        upstream_base_url: "https://upstream.example/v1".to_string(),
        inject_session_header: false,
        user_agent: "probe-test".to_string(),
        client_api_key: "opaque-live-key-1234567890".to_string(),
        custom_models: None,
    }
}

fn model(id: &str, kind: &str, limited_regions: bool) -> ModelInfo {
    ModelInfo {
        id: id.to_string(),
        name: id.to_string(),
        r#type: Some(kind.to_string()),
        context: 0,
        vision: false,
        tools: true,
        quota_usd: None,
        limited_regions,
        training_required: false,
        recommended_api: "chat-completions".to_string(),
    }
}

fn client(base_url: &str, secret: &str) -> ProbeClient {
    ProbeClient::with_base_url(base_url, Redactor::new([secret])).unwrap()
}

#[test]
fn probe_result_serializes_swift_camel_case_contract() {
    let result = ProbeResult {
        status: Some(200),
        available: true,
        tool_calls: Some(1),
        latency: Some(0.12),
        error: None,
        ts: 1_700_000_000,
        reason: None,
    };

    assert_eq!(
        serde_json::to_value(result).unwrap(),
        json!({
            "status": 200,
            "available": true,
            "toolCalls": 1,
            "latency": 0.12,
            "error": null,
            "ts": 1_700_000_000_i64,
            "reason": null
        })
    );
}

#[tokio::test]
async fn success_probe_sends_exact_request_and_counts_tool_calls() {
    let server = spawn_server(TestReply::raw(
        StatusCode::OK,
        r#"{"choices":[{"message":{"tool_calls":[{"id":"one"}]}}]}"#,
    ))
    .await;
    let model = model("chat-one", "chat", false);
    let profile = profile(&server.base_url);
    let started = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;

    let result = client(&server.base_url, "opaque-live-key-1234567890")
        .probe(&model, &profile)
        .await;

    assert_eq!(result.status, Some(200));
    assert!(result.available);
    assert_eq!(result.tool_calls, Some(1));
    assert!(result.latency.is_some_and(|latency| latency >= 0.0));
    assert_eq!(result.error, None);
    assert_eq!(result.reason, None);
    assert!((started..=started + 2).contains(&result.ts));

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/v1/chat/completions");
    assert!(request
        .content_type
        .as_deref()
        .is_some_and(|value| value.starts_with("application/json")));
    assert_eq!(
        request.body,
        json!({
            "model": "chat-one",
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
        })
    );
}

#[tokio::test]
async fn per_request_timeout_stops_a_delayed_response() {
    let server = spawn_server(
        TestReply::json(StatusCode::OK, json!({"choices": [{"message": {}}]}))
            .delayed(Duration::from_secs(2)),
    )
    .await;
    let model = model("slow-chat", "chat", false);
    let profile = profile(&server.base_url);
    let config = ProbeConfig::from_base_url(&server.base_url)
        .unwrap()
        .with_timeout(Duration::from_millis(100));
    let client =
        ProbeClient::from_config(config, Redactor::new(["opaque-live-key-1234567890"])).unwrap();
    let started = Instant::now();

    let result = client.probe(&model, &profile).await;
    let elapsed = started.elapsed();

    assert!(elapsed >= Duration::from_millis(75));
    assert!(elapsed < Duration::from_millis(1_500));
    assert_eq!(result.status, None);
    assert!(!result.available);
    assert_eq!(result.tool_calls, None);
    assert!(result.error.is_some());
    assert!(result.reason.is_some());
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn response_body_timeout_is_a_failure_not_a_success() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut chunk = [0_u8; 1024];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            let read = socket.read(&mut chunk).await.unwrap();
            if read == 0 {
                break;
            }
            request.extend_from_slice(&chunk[..read]);
        }

        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        socket.flush().await.unwrap();
        tokio::time::sleep(Duration::from_secs(2)).await;
    });
    let base_url = format!("http://127.0.0.1:{}/v1", address.port());
    let model = model("stalled-body", "chat", false);
    let profile = profile(&base_url);
    let config = ProbeConfig::from_base_url(&base_url)
        .unwrap()
        .with_timeout(Duration::from_millis(100));
    let client =
        ProbeClient::from_config(config, Redactor::new(["opaque-live-key-1234567890"])).unwrap();
    let started = Instant::now();

    let result = client.probe(&model, &profile).await;
    let elapsed = started.elapsed();
    server.abort();

    assert!(elapsed >= Duration::from_millis(75));
    assert!(elapsed < Duration::from_millis(1_500));
    assert_eq!(result.status, None);
    assert!(!result.available);
    assert_eq!(result.tool_calls, None);
    assert!(result
        .error
        .as_deref()
        .is_some_and(|error| error.to_lowercase().contains("body")));
    assert!(result
        .reason
        .as_deref()
        .is_some_and(|reason| !reason.contains("HTTP 200")));
}

#[tokio::test]
async fn failures_translate_known_http_and_region_cases() {
    struct Case {
        status: StatusCode,
        body: Value,
        limited_regions: bool,
        expected_error: Option<&'static str>,
        expected_reason: &'static str,
    }

    let cases = [
        Case {
            status: StatusCode::UNAUTHORIZED,
            body: json!({"error": {"type": "invalid_key"}}),
            limited_regions: false,
            expected_error: Some("invalid_key"),
            expected_reason:
                "鉴权失败：检查「Probe Profile」的 API Key 是否有效/有该模型权限",
        },
        Case {
            status: StatusCode::FORBIDDEN,
            body: json!({"error": {"message": "RegionError blocked"}}),
            limited_regions: false,
            expected_error: Some("RegionError blocked"),
            expected_reason:
                "地区限制：Console › Settings › Privacy › Regions 打开 Global",
        },
        Case {
            status: StatusCode::FORBIDDEN,
            body: json!({}),
            limited_regions: true,
            expected_error: Some("{}"),
            expected_reason:
                "地区限制：Console › Settings › Privacy › Regions 打开 Global",
        },
        Case {
            status: StatusCode::BAD_REQUEST,
            body: json!({"error": {"message": "TRAIN endpoint required"}}),
            limited_regions: false,
            expected_error: Some("TRAIN endpoint required"),
            expected_reason:
                "需授权训练数据端点：Console › Settings › Privacy 打开「Allow paid endpoints that train on request data」",
        },
        Case {
            status: StatusCode::NOT_FOUND,
            body: json!("model missing"),
            limited_regions: false,
            expected_error: Some("\"model missing\""),
            expected_reason: "模型不存在或未对该账号开放",
        },
    ];

    for (index, case) in cases.into_iter().enumerate() {
        let server = spawn_server(TestReply::json(case.status, case.body)).await;
        let profile = profile(&server.base_url);
        let model = model(&format!("case-{index}"), "chat", case.limited_regions);
        let result = client(&server.base_url, "opaque-live-key-1234567890")
            .probe(&model, &profile)
            .await;

        assert_eq!(result.status, Some(case.status.as_u16()));
        assert!(!result.available);
        assert_eq!(result.tool_calls, None);
        assert_eq!(result.error.as_deref(), case.expected_error);
        assert_eq!(result.reason.as_deref(), Some(case.expected_reason));
    }
}

#[tokio::test]
async fn connection_refusal_is_returned_as_a_failure_result() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let base_url = format!("http://127.0.0.1:{}/v1", address.port());
    let model = model("unreachable", "chat", false);
    let profile = profile(&base_url);

    let result = client(&base_url, "opaque-live-key-1234567890")
        .probe(&model, &profile)
        .await;

    assert_eq!(result.status, None);
    assert!(!result.available);
    assert_eq!(result.tool_calls, None);
    assert!(result
        .error
        .as_deref()
        .is_some_and(|error| !error.is_empty()));
    assert!(result
        .reason
        .as_deref()
        .is_some_and(|reason| !reason.is_empty()));
    assert!(!result.error.as_deref().unwrap().contains("opaque-live-key"));
}

#[tokio::test]
async fn failures_are_redacted_before_returning_and_translating() {
    let secret = "sk-abcdefgh12345678";
    let server = spawn_server(TestReply::json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": {"message": format!("upstream rejected {secret}")}}),
    ))
    .await;
    let profile = profile(&server.base_url);
    let model = model("redacted", "chat", false);

    let result = client(&server.base_url, secret)
        .probe(&model, &profile)
        .await;

    let error = result.error.unwrap();
    let reason = result.reason.unwrap();
    assert!(!error.contains(secret));
    assert!(!reason.contains(secret));
    assert_eq!(error, "upstream rejected <redacted>");
    assert_eq!(reason, "HTTP 500：upstream rejected <redacted>");
}

#[tokio::test]
async fn only_chat_models_are_dispatched_in_ascending_id_order() {
    let server = spawn_server(TestReply::json(
        StatusCode::OK,
        json!({"choices": [{"message": {}}]}),
    ))
    .await;
    let models = vec![
        model("zeta", "chat", false),
        model("embedding", "embedding", false),
        model("alpha", "chat", false),
        model("middle", "chat", false),
    ];
    let profile = profile(&server.base_url);
    let config = ProbeConfig::from_base_url(&server.base_url)
        .unwrap()
        .with_concurrency(1);
    let client =
        ProbeClient::from_config(config, Redactor::new(["opaque-live-key-1234567890"])).unwrap();

    let results = client.probe_all(&models, &profile, None).await;

    assert_eq!(
        results.keys().cloned().collect::<Vec<_>>(),
        vec!["alpha", "middle", "zeta"]
    );
    assert!(results
        .values()
        .all(|result| result.available && result.tool_calls == Some(0)));
    let dispatched = server
        .requests()
        .into_iter()
        .map(|request| request.body["model"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert_eq!(dispatched, vec!["alpha", "middle", "zeta"]);
}

#[tokio::test]
async fn default_probe_all_limits_concurrency_to_six_and_reports_progress() {
    let server = spawn_server(
        TestReply::json(StatusCode::OK, json!({"choices": [{"message": {}}]}))
            .delayed(Duration::from_millis(100)),
    )
    .await;
    let models = (0..12)
        .map(|index| model(&format!("model-{index:02}"), "chat", false))
        .collect::<Vec<_>>();
    let profile = profile(&server.base_url);
    let progress = Arc::new(Mutex::new(Vec::<(usize, usize)>::new()));
    let progress_sink = Arc::clone(&progress);
    let callback: ProgressCallback = Arc::new(move |completed, total| {
        progress_sink.lock().unwrap().push((completed, total));
    });

    let results = client(&server.base_url, "opaque-live-key-1234567890")
        .probe_all(&models, &profile, Some(callback))
        .await;

    assert_eq!(results.len(), 12);
    assert_eq!(server.max_active(), 6);
    let progress = progress.lock().unwrap();
    assert_eq!(progress.len(), 12);
    assert_eq!(progress.last(), Some(&(12, 12)));
}

#[test]
fn probe_defaults_match_the_required_contract() {
    let config = ProbeConfig::for_proxy(8787);

    assert_eq!(config.timeout(), Duration::from_secs(25));
    assert_eq!(config.concurrency(), 6);
    assert_eq!(
        config.endpoint().as_str(),
        "http://127.0.0.1:8787/v1/chat/completions"
    );
}

#[test]
fn probe_client_constructors_return_results_instead_of_panicking() {
    assert!(ProbeClient::from_config(
        ProbeConfig::for_proxy(8787),
        Redactor::new(["known-key-123456"])
    )
    .is_ok());
    assert!(ProbeClient::for_proxy(8787, Redactor::new(["known-key-123456"])).is_ok());
    assert!(ProbeClient::with_base_url(
        "http://127.0.0.1:8787/v1",
        Redactor::new(["known-key-123456"])
    )
    .is_ok());
    assert!(matches!(
        ProbeClient::with_base_url("relative-url", Redactor::new(["known-key-123456"]))
            .unwrap_err(),
        ProbeError::InvalidBaseUrl(_)
    ));
}

#[test]
fn cache_keys_and_ttl_boundaries_use_the_injected_clock() {
    let directory = tempfile::tempdir().unwrap();
    let profile = profile("https://upstream.example/v1");
    let mut cache = ProbeCache::load(
        directory.path().join("probe-cache.json"),
        Redactor::new(["opaque-live-key-1234567890"]),
    );

    cache.store(
        &profile,
        "success-model",
        ProbeResult {
            status: Some(200),
            available: true,
            tool_calls: Some(0),
            latency: Some(0.01),
            error: None,
            ts: 1_000,
            reason: None,
        },
    );
    cache.store(
        &profile,
        "failure-model",
        ProbeResult {
            status: Some(500),
            available: false,
            tool_calls: None,
            latency: Some(0.02),
            error: Some("failed".to_string()),
            ts: 1_000,
            reason: Some("HTTP 500：failed".to_string()),
        },
    );

    assert_eq!(
        ProbeCache::key_for(&profile, "success-model"),
        "provider-a|https://upstream.example/v1|success-model"
    );
    assert!(cache
        .reusable(&profile, "success-model", 1_000 + 86_399)
        .is_some());
    assert!(cache
        .reusable(&profile, "success-model", 1_000 + 86_400)
        .is_none());
    assert!(cache
        .reusable(&profile, "failure-model", 1_000 + 1_799)
        .is_some());
    assert!(cache
        .reusable(&profile, "failure-model", 1_000 + 1_800)
        .is_none());
    assert!(cache.reusable(&profile, "success-model", 999).is_none());
}

#[test]
fn cache_missing_and_malformed_files_load_empty() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("missing.json");
    let malformed = directory.path().join("malformed.json");
    fs::write(&malformed, b"{not-json").unwrap();

    let missing_cache = ProbeCache::load(missing, Redactor::new(["known-key-123456"]));
    let malformed_cache = ProbeCache::load(malformed, Redactor::new(["known-key-123456"]));

    assert!(missing_cache.entries().is_empty());
    assert!(malformed_cache.entries().is_empty());
}

#[test]
fn cache_redacts_loaded_and_stored_values_and_saves_pretty_private_json() {
    let secret = "opaque-live-key-1234567890";
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("probe-cache.json");
    let profile = profile("https://upstream.example/v1");
    let loaded_key = "provider-a|https://upstream.example/v1|loaded-model";
    fs::write(
        &path,
        serde_json::to_vec(&json!({
            (loaded_key): {
                "status": 500,
                "available": false,
                "toolCalls": null,
                "latency": 0.1,
                "error": format!("loaded {secret}"),
                "ts": 1_000,
                "reason": format!("HTTP 500：loaded {secret}")
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let mut cache = ProbeCache::load(&path, Redactor::new([secret]));
    let loaded = cache.reusable(&profile, "loaded-model", 1_000).unwrap();
    assert_eq!(loaded.error.as_deref(), Some("loaded <redacted>"));
    assert_eq!(
        loaded.reason.as_deref(),
        Some("HTTP 500：loaded <redacted>")
    );

    cache.store(
        &profile,
        "stored-model",
        ProbeResult {
            status: Some(500),
            available: false,
            tool_calls: None,
            latency: Some(0.2),
            error: Some(format!("stored {secret}")),
            ts: 1_000,
            reason: Some(format!("HTTP 500：stored {secret}")),
        },
    );
    cache.save().unwrap();

    let output = fs::read_to_string(&path).unwrap();
    assert!(!output.contains(secret));
    assert!(output.contains('\n'));
    assert!(output.contains("  \""));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[cfg(unix)]
#[test]
fn cache_save_atomically_replaces_the_existing_file() {
    use std::os::unix::fs::MetadataExt;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("probe-cache.json");
    let profile = profile("https://upstream.example/v1");
    fs::write(&path, b"{}").unwrap();
    let mut cache = ProbeCache::load(&path, Redactor::new(["known-key-123456"]));
    let previous_inode = fs::metadata(&path).unwrap().ino();

    cache.store(
        &profile,
        "atomic-model",
        ProbeResult {
            status: Some(200),
            available: true,
            tool_calls: Some(0),
            latency: Some(0.01),
            error: None,
            ts: 1_000,
            reason: None,
        },
    );
    cache.save().unwrap();

    let current_inode = fs::metadata(&path).unwrap().ino();
    assert_ne!(current_inode, previous_inode);
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn cache_save_cleans_up_temporary_file_on_failure() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("probe-cache.json");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("sentinel"), b"unchanged").unwrap();
    let cache = ProbeCache::load(&target, Redactor::new(["known-key-123456"]));

    let error = cache.save().unwrap_err();

    assert!(matches!(error, ProbeError::Io(_)));
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    assert_eq!(fs::read(target.join("sentinel")).unwrap(), b"unchanged");
}

#[cfg(unix)]
#[test]
fn cache_load_hardens_existing_file_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("probe-cache.json");
    fs::write(&path, b"{}").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

    let cache = ProbeCache::load(&path, Redactor::new(["known-key-123456"]));

    assert!(cache.entries().is_empty());
    let mode = fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[cfg(unix)]
#[test]
fn cache_load_replaces_malformed_file_with_private_empty_cache() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("probe-cache.json");
    fs::write(&path, b"{not-json").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

    let cache = ProbeCache::load(&path, Redactor::new(["known-key-123456"]));

    assert!(cache.entries().is_empty());
    let contents = fs::read(&path).unwrap();
    let stored: BTreeMap<String, ProbeResult> = serde_json::from_slice(&contents).unwrap();
    assert!(stored.is_empty());
    let mode = fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn translator_covers_generic_and_unknown_failures() {
    let redactor = Redactor::new(["known-key-123456"]);
    let profile = profile("https://upstream.example/v1");
    let model = model("translated", "chat", false);
    let long_message = format!("known-key-123456 {}", "x".repeat(200));

    assert_eq!(
        translate_reason(Some(500), Some(&long_message), &model, &profile, &redactor),
        Some(format!("HTTP 500：<redacted> {}", "x".repeat(149)))
    );
    assert_eq!(
        translate_reason(None, Some("plain failure"), &model, &profile, &redactor),
        Some("plain failure".to_string())
    );
    assert_eq!(
        translate_reason(None, None, &model, &profile, &redactor),
        Some("请求失败（无错误信息）".to_string())
    );
    assert_eq!(
        translate_reason(Some(200), Some("ignored"), &model, &profile, &redactor),
        None
    );
}
