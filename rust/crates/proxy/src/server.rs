use std::{
    fmt,
    io::ErrorKind,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::Router;
use goforbuddy_core::{redact::Redactor, session::session_id_for_body};
use url::Url;

use crate::headers::upstream_headers;
use crate::router::{is_allowed, is_unsafe_path, normalized_path, HEALTH_BODY};
use crate::stream::body_marks_stream;
use crate::upstream::upstream_url;
use tokio::net::TcpListener;

pub const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_HEADER_BYTES: usize = 64 * 1024;

/// Callback contract for already-redacted proxy log lines.
///
/// Hooks run synchronously on an async worker and therefore must not block.
/// A disk-backed logger should forward lines through a dedicated writer thread
/// or a bounded channel owned by the shell, never through an unbounded queue.
type LogHook = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Clone)]
pub struct ProxyConfig {
    pub port: u16,
    pub upstream_base: Url,
    pub user_agent: String,
    pub inject_session_header: bool,
    pub timeout: Duration,
    pub api_key: String,
    /// Private so external code cannot bypass `with_log` and `log`.
    log: Option<LogHook>,
}

impl fmt::Debug for ProxyConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProxyConfig")
            .field("port", &self.port)
            .field("upstream_base", &self.upstream_base)
            .field("user_agent", &self.user_agent)
            .field("inject_session_header", &self.inject_session_header)
            .field("timeout", &self.timeout)
            .field("api_key", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl ProxyConfig {
    pub fn new(
        port: u16,
        upstream_base: Url,
        user_agent: impl Into<String>,
        inject_session_header: bool,
        timeout: Duration,
        api_key: impl Into<String>,
    ) -> Self {
        Self {
            port,
            upstream_base,
            user_agent: user_agent.into(),
            inject_session_header,
            timeout,
            api_key: api_key.into(),
            log: None,
        }
    }

    /// Installs the only externally reachable log callback.
    ///
    /// The callback receives lines already passed through the same `Redactor`
    /// rules used by core logging. It must be non-blocking; disk writes should
    /// happen on a dedicated thread or through a bounded channel in the shell.
    pub fn with_log(mut self, log: Arc<dyn Fn(&str) + Send + Sync>) -> Self {
        self.log = Some(log);
        self
    }

    fn log(&self, message: &str) {
        if let Some(log) = self.log.as_ref() {
            let redactor = Redactor::new([self.api_key.as_str()]);
            log(&redactor.redact(message));
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("端口 {port} 已被占用，代理未启动")]
    PortInUse { port: u16 },
    #[error("代理监听失败: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone)]
struct AppState {
    config: ProxyConfig,
    client: reqwest::Client,
}

pub fn router(config: ProxyConfig) -> Router {
    let client = reqwest::Client::builder()
        .timeout(config.timeout)
        .build()
        .expect("reqwest client must build");
    let state = Arc::new(AppState { config, client });

    Router::new()
        .route("/", any(health))
        .route("/health", any(health))
        .route("/v1/models", any(forward_models))
        .route("/v1/chat/completions", any(forward_chat))
        .fallback(not_found)
        .layer(middleware::from_fn(limit_request_headers))
        .with_state(state)
}

pub async fn bind_and_serve(config: ProxyConfig) -> Result<(), ServeError> {
    let address = SocketAddr::from(([127, 0, 0, 1], config.port));
    let listener = TcpListener::bind(address).await.map_err(|error| {
        if error.kind() == ErrorKind::AddrInUse {
            ServeError::PortInUse { port: config.port }
        } else {
            ServeError::Io(error)
        }
    })?;

    axum::serve(listener, router(config))
        .await
        .map_err(ServeError::Io)
}

async fn health(method: Method, uri: Uri) -> Response {
    if method != Method::GET {
        return not_found(uri).await;
    }

    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        HEALTH_BODY,
    )
        .into_response()
}

async fn not_found(uri: Uri) -> Response {
    error_response(
        StatusCode::NOT_FOUND,
        &format!("unknown path: {}", normalized_path(uri.path())),
    )
}

async fn limit_request_headers(request: Request, next: Next) -> Response {
    let header_bytes = request
        .headers()
        .iter()
        .fold(0usize, |total, (name, value)| {
            total.saturating_add(
                name.as_str()
                    .len()
                    .saturating_add(value.as_bytes().len())
                    .saturating_add(4),
            )
        });
    if header_bytes > MAX_HEADER_BYTES {
        return error_response(
            StatusCode::BAD_REQUEST,
            "request headers exceed 65536 byte limit",
        );
    }

    next.run(request).await
}

async fn forward_models(State(state): State<Arc<AppState>>, request: Request) -> Response {
    let (parts, _) = request.into_parts();
    let path = parts.uri.path();
    let started = Instant::now();
    let request_line = format!("{} {}", parts.method, path);
    state.config.log(&format!("request {request_line}"));
    if !is_allowed(parts.method.as_str(), path) || is_unsafe_path(path) {
        return not_found_from_path(path);
    }
    let accept = parts
        .headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok());
    let Some(url) = upstream_url(path, parts.uri.query(), &state.config.upstream_base) else {
        return error_response(StatusCode::BAD_GATEWAY, "upstream url invalid");
    };
    let headers = upstream_headers(&state.config, accept);

    match state.client.get(url).headers(headers).send().await {
        Ok(upstream) => {
            let status = upstream.status().as_u16();
            state.config.log(&format!(
                "response {request_line} status={status} duration_ms={}",
                started.elapsed().as_millis()
            ));
            relay_response(upstream, false).await
        }
        Err(error) => {
            state.config.log(&format!(
                "upstream error {request_line} reason={error} duration_ms={}",
                started.elapsed().as_millis()
            ));
            error_response(
                StatusCode::BAD_GATEWAY,
                &format!("upstream connect failed: {error}"),
            )
        }
    }
}

async fn forward_chat(State(state): State<Arc<AppState>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path();
    let started = Instant::now();
    let request_line = format!("{} {}", parts.method, path);
    state.config.log(&format!("request {request_line}"));
    if !is_allowed(parts.method.as_str(), path) || is_unsafe_path(path) {
        return not_found_from_path(path);
    }

    let chunked = parts
        .headers
        .get(header::TRANSFER_ENCODING)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false);
    if chunked {
        return error_response(
            StatusCode::LENGTH_REQUIRED,
            "Transfer-Encoding: chunked is not supported; send Content-Length",
        );
    }

    let body = match axum::body::to_bytes(body, MAX_BODY_BYTES).await {
        Ok(body) => body,
        Err(_) => {
            return error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                &format!("request body exceeds {} byte limit", MAX_BODY_BYTES),
            )
        }
    };

    let streaming = body_marks_stream(&body);
    let accept = parts
        .headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok());
    let Some(url) = upstream_url(path, parts.uri.query(), &state.config.upstream_base) else {
        return error_response(StatusCode::BAD_GATEWAY, "upstream url invalid");
    };

    let mut headers = upstream_headers(&state.config, accept);
    if state.config.inject_session_header {
        if let Ok(value) = HeaderValue::from_str(&session_id_for_body(&body)) {
            headers.insert("x-opencode-session", value);
        }
    }

    match state
        .client
        .post(url)
        .headers(headers)
        .body(body)
        .send()
        .await
    {
        Ok(upstream) => {
            let status = upstream.status().as_u16();
            state.config.log(&format!(
                "response {request_line} status={status} duration_ms={}",
                started.elapsed().as_millis()
            ));
            relay_response(upstream, streaming).await
        }
        Err(error) => {
            state.config.log(&format!(
                "upstream error {request_line} reason={error} duration_ms={}",
                started.elapsed().as_millis()
            ));
            error_response(
                StatusCode::BAD_GATEWAY,
                &format!("upstream connect failed: {error}"),
            )
        }
    }
}

async fn relay_response(upstream: reqwest::Response, streaming: bool) -> Response {
    let status =
        StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let default_type = if streaming {
        "text/event-stream"
    } else {
        "application/json"
    };
    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_static(default_type));

    if streaming {
        let mut response = Response::new(Body::from_stream(upstream.bytes_stream()));
        *response.status_mut() = status;
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, content_type);
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        response
    } else {
        match upstream.bytes().await {
            Ok(payload) => {
                let mut response = payload.into_response();
                *response.status_mut() = status;
                response
                    .headers_mut()
                    .insert(header::CONTENT_TYPE, content_type);
                response
            }
            Err(error) => error_response(
                StatusCode::BAD_GATEWAY,
                &format!("upstream read failed: {error}"),
            ),
        }
    }
}

fn not_found_from_path(path: &str) -> Response {
    error_response(
        StatusCode::NOT_FOUND,
        &format!("unknown path: {}", normalized_path(path)),
    )
}

fn error_response(status: StatusCode, message: &str) -> Response {
    let payload = serde_json::json!({
        "error": {"message": message, "type": "bridge_error"}
    });
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        payload.to_string(),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn log_hook_receives_already_redacted_content() {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let hook_lines = lines.clone();
        let config = ProxyConfig::new(
            0,
            "http://127.0.0.1".parse().unwrap(),
            "test-agent",
            false,
            Duration::from_secs(1),
            "configured-live-key-123456",
        )
        .with_log(Arc::new(move |line: &str| {
            hook_lines.lock().unwrap().push(line.to_string());
        }));

        config.log("Bearer configured-live-key-123456");

        assert_eq!(lines.lock().unwrap().as_slice(), ["Bearer <redacted>"]);
    }
}
