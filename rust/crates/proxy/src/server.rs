use std::{
    fmt,
    io::{self, ErrorKind},
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::{Duration, Instant},
};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::serve::Listener;
use axum::Router;
use goforbuddy_core::{redact::Redactor, session::session_id_for_body};
use hyper::server::conn::http1;
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use url::Url;

use crate::headers::upstream_headers;
use crate::router::{is_allowed, is_unsafe_path, normalized_path, HEALTH_BODY};
use crate::stream::body_marks_stream;
use crate::upstream::upstream_url;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Semaphore};
use tokio::task::{JoinHandle, JoinSet};

pub const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_HEADER_BYTES: usize = 64 * 1024;

const PREFLIGHT_CHUNK_BYTES: usize = 8 * 1024;
const HYPER_MAX_REQUEST_LINE_BYTES: usize = 65_534;
const PREFLIGHT_HEAD_TERMINATOR_BYTES: usize = 4;
const PREFLIGHT_MAX_IN_PROGRESS: usize = 64;
const PREFLIGHT_BUFFER_LIMIT: usize = HYPER_MAX_REQUEST_LINE_BYTES
    + MAX_HEADER_BYTES
    + PREFLIGHT_HEAD_TERMINATOR_BYTES
    + PREFLIGHT_CHUNK_BYTES;
const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(30);
const MIN_HEADER_CONTRIBUTION_BYTES: usize = 4;
/// `header_bytes` charges at least four bytes per field, so this conservative
/// bound lets the byte preflight, rather than Hyper's parser, decide the limit.
const PARSER_MAX_HEADERS: usize = MAX_HEADER_BYTES / MIN_HEADER_CONTRIBUTION_BYTES;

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
    pub max_body_bytes: usize,
    /// Private so external code cannot bypass `with_log` and `log`.
    log: Option<LogHook>,
    redactor: Redactor,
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
            .field("max_body_bytes", &self.max_body_bytes)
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
        let api_key = api_key.into();
        Self {
            port,
            upstream_base,
            user_agent: user_agent.into(),
            inject_session_header,
            timeout,
            api_key: api_key.clone(),
            max_body_bytes: MAX_BODY_BYTES,
            log: None,
            redactor: Redactor::new([api_key]),
        }
    }

    pub fn with_max_body_bytes(mut self, max_body_bytes: usize) -> Self {
        self.max_body_bytes = max_body_bytes;
        self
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
            log(&self.redactor.redact(message));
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
        .layer(middleware::from_fn_with_state(
            state.clone(),
            limit_request_headers,
        ))
        .layer(middleware::from_fn_with_state(state.clone(), log_request))
        .with_state(state)
}

/// Serves exactly one HTTP/1 request per accepted TCP connection.
///
/// `PrefetchedStream` exposes EOF after the first request head and its declared
/// `Content-Length` body, so clients must open a fresh connection for each
/// request. This keeps request framing deterministic while retaining the
/// preflight JSON error for oversized first heads.
pub async fn serve(listener: TcpListener, config: ProxyConfig) -> Result<(), ServeError> {
    let mut listener = PreflightListener::new(listener, config.clone())?;
    let connection_log_config = config.clone();
    let app = router(config);
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            (stream, _) = listener.accept() => {
                let app = app.clone();
                let connection_log_config = connection_log_config.clone();
                connections.spawn(async move {
                    let mut builder = http1::Builder::new();
                    builder.half_close(true);
                    builder.max_headers(PARSER_MAX_HEADERS);
                    if let Err(error) = builder
                        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(app))
                        .await
                    {
                        connection_log_config.log(&connection_error_log_message(&error));
                    }
                });
            }
            joined = connections.join_next(), if !connections.is_empty() => {
                if let Some(Err(error)) = joined {
                    connection_log_config.log(&format!(
                        "connection task error canceled={}",
                        error.is_cancelled()
                    ));
                }
            }
        }
    }
}

fn connection_error_log_message(error: &hyper::Error) -> String {
    let kind = if error.is_parse_too_large() {
        "parse_too_large"
    } else if error.is_parse_status() {
        "parse_status"
    } else if error.is_parse_version_h2() {
        "parse_version_h2"
    } else if error.is_parse() {
        "parse"
    } else if error.is_user() {
        "user"
    } else if error.is_canceled() {
        "canceled"
    } else if error.is_closed() {
        "closed"
    } else if error.is_incomplete_message() {
        "incomplete_message"
    } else {
        "other"
    };
    format!("connection error kind={kind}")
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

    serve(listener, config).await
}

async fn health(State(state): State<Arc<AppState>>, method: Method, uri: Uri) -> Response {
    if method != Method::GET {
        return not_found(State(state), uri).await;
    }

    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        HEALTH_BODY,
    )
        .into_response()
}

async fn not_found(State(state): State<Arc<AppState>>, uri: Uri) -> Response {
    error_response(
        &state,
        StatusCode::NOT_FOUND,
        &format!("unknown path: {}", normalized_path(uri.path())),
    )
}

async fn limit_request_headers(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    let header_bytes = header_bytes(
        request
            .headers()
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_bytes())),
    );
    if !within_header_limit(header_bytes) {
        return error_response(&state, StatusCode::BAD_REQUEST, &header_limit_message());
    }

    next.run(request).await
}

async fn log_request(State(state): State<Arc<AppState>>, request: Request, next: Next) -> Response {
    let started = Instant::now();
    let method = request.method().clone();
    let path = normalized_path(request.uri().path()).to_string();
    let response = next.run(request).await;
    state.config.log(&format!(
        "request method={method} path={path} status={} duration_ms={}",
        response.status().as_u16(),
        started.elapsed().as_millis()
    ));
    response
}

pub fn header_bytes<I, N, V>(headers: I) -> usize
where
    I: IntoIterator<Item = (N, V)>,
    N: AsRef<[u8]>,
    V: AsRef<[u8]>,
{
    headers.into_iter().fold(0usize, |total, (name, value)| {
        total.saturating_add(
            name.as_ref()
                .len()
                .saturating_add(value.as_ref().len())
                .saturating_add(4),
        )
    })
}

pub fn within_header_limit(header_bytes: usize) -> bool {
    header_bytes <= MAX_HEADER_BYTES
}

fn header_limit_message() -> String {
    format!("request headers exceed {MAX_HEADER_BYTES} byte limit")
}

struct PrefetchedStream {
    reader: OwnedReadHalf,
    writer: OwnedWriteHalf,
    prefix: Vec<u8>,
    offset: usize,
    remaining_body: usize,
}

impl PrefetchedStream {
    fn new(stream: TcpStream, mut prefix: Vec<u8>) -> Self {
        let request_end = request_extent(&prefix).unwrap_or(prefix.len());
        let remaining_body = request_end.saturating_sub(prefix.len());
        prefix.truncate(request_end);
        let (reader, writer) = stream.into_split();
        Self {
            reader,
            writer,
            prefix,
            offset: 0,
            remaining_body,
        }
    }
}

impl AsyncRead for PrefetchedStream {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if buffer.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        if this.offset < this.prefix.len() {
            let available = &this.prefix[this.offset..];
            let count = available.len().min(buffer.remaining());
            buffer.put_slice(&available[..count]);
            this.offset += count;
            return Poll::Ready(Ok(()));
        }

        if this.remaining_body == 0 {
            return Poll::Ready(Ok(()));
        }

        let count_limit = this.remaining_body.min(buffer.remaining());
        let mut limited = ReadBuf::new(buffer.initialize_unfilled_to(count_limit));
        match Pin::new(&mut this.reader).poll_read(context, &mut limited) {
            Poll::Ready(Ok(())) => {
                let count = limited.filled().len();
                this.remaining_body -= count;
                buffer.advance(count);
                Poll::Ready(Ok(()))
            }
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
        }
    }
}

impl AsyncWrite for PrefetchedStream {
    fn poll_write(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        Pin::new(&mut this.writer).poll_write(context, buffer)
    }

    fn poll_flush(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut this.writer).poll_flush(context)
    }

    fn poll_shutdown(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut this.writer).poll_shutdown(context)
    }
}

struct PreflightListener {
    receiver: mpsc::Receiver<(PrefetchedStream, SocketAddr)>,
    address: SocketAddr,
    accept_task: JoinHandle<()>,
}

impl PreflightListener {
    fn new(listener: TcpListener, config: ProxyConfig) -> Result<Self, ServeError> {
        let address = listener.local_addr().map_err(ServeError::Io)?;
        let (sender, receiver) = mpsc::channel(64);
        let capacity = Arc::new(Semaphore::new(PREFLIGHT_MAX_IN_PROGRESS));

        let accept_task = tokio::spawn(async move {
            let mut preflights = JoinSet::new();
            loop {
                while preflights.try_join_next().is_some() {}
                let permit = Arc::clone(&capacity)
                    .acquire_owned()
                    .await
                    .expect("preflight semaphore must remain open");
                match listener.accept().await {
                    Ok((stream, address)) => {
                        let sender = sender.clone();
                        let config = config.clone();
                        preflights.spawn(async move {
                            let _permit = permit;
                            if let Some(stream) = preflight_connection(stream, config).await {
                                let _ = sender.send((stream, address)).await;
                            }
                        });
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            }
        });

        Ok(Self {
            receiver,
            address,
            accept_task,
        })
    }
}

impl Drop for PreflightListener {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

impl axum::serve::Listener for PreflightListener {
    type Io = PrefetchedStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        self.receiver
            .recv()
            .await
            .expect("preflight listener task stopped unexpectedly")
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.address)
    }
}

async fn preflight_connection(stream: TcpStream, config: ProxyConfig) -> Option<PrefetchedStream> {
    preflight_connection_with_timeout(stream, PREFLIGHT_TIMEOUT, config).await
}

async fn preflight_connection_with_timeout(
    stream: TcpStream,
    timeout: Duration,
    config: ProxyConfig,
) -> Option<PrefetchedStream> {
    let started = Instant::now();
    let collection = async move {
        let mut stream = stream;
        let mut prefix = Vec::with_capacity(PREFLIGHT_CHUNK_BYTES);
        loop {
            if let Some(end) = find_header_end(&prefix) {
                match raw_header_bytes(&prefix[..end]) {
                    Some(bytes) if !within_header_limit(bytes) => {
                        let (method, path) = request_line_summary(&prefix);
                        reject_oversized_headers(stream, &config, &method, &path, started).await;
                        return None;
                    }
                    Some(_) | None => return Some(PrefetchedStream::new(stream, prefix)),
                }
            }

            if prefix.len() >= PREFLIGHT_BUFFER_LIMIT {
                let (method, path) = request_line_summary(&prefix);
                reject_oversized_headers(stream, &config, &method, &path, started).await;
                return None;
            }

            let mut chunk = [0u8; PREFLIGHT_CHUNK_BYTES];
            let count = match stream.read(&mut chunk).await {
                Ok(count) => count,
                Err(_) => return None,
            };
            if count == 0 {
                return None;
            }
            prefix.extend_from_slice(&chunk[..count]);
        }
    };

    tokio::time::timeout(timeout, collection)
        .await
        .unwrap_or_default()
}

fn find_header_end(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|position| position + 4)
}

fn request_extent(request: &[u8]) -> Option<usize> {
    let head_end = find_header_end(request)?;
    Some(head_end.saturating_add(declared_content_length(&request[..head_end]).unwrap_or(0)))
}

fn declared_content_length(request_head: &[u8]) -> Option<usize> {
    let request_line_end = request_head
        .windows(2)
        .position(|window| window == b"\r\n")?;
    let headers_start = request_line_end + 2;
    let headers_end = request_head.len().checked_sub(2)?;
    if headers_start > headers_end {
        return None;
    }

    let mut content_length = None;
    let mut cursor = headers_start;
    while cursor < headers_end {
        let line_end = request_head[cursor..headers_end]
            .windows(2)
            .position(|window| window == b"\r\n")?
            + cursor;
        let line = &request_head[cursor..line_end];
        let colon = line.iter().position(|byte| *byte == b':')?;
        let name = &line[..colon];
        if name.eq_ignore_ascii_case(b"content-length") {
            let value = trim_ascii_whitespace(&line[colon + 1..]);
            let parsed = std::str::from_utf8(value).ok()?.parse::<usize>().ok()?;
            if content_length.is_some_and(|existing| existing != parsed) {
                return None;
            }
            content_length = Some(parsed);
        }
        cursor = line_end + 2;
    }
    content_length
}

fn raw_header_bytes(request_head: &[u8]) -> Option<usize> {
    let request_line_end = request_head
        .windows(2)
        .position(|window| window == b"\r\n")?;
    let headers_start = request_line_end + 2;
    let headers_end = request_head.len().checked_sub(2)?;
    if headers_start > headers_end {
        return None;
    }

    let mut total = 0usize;
    let mut cursor = headers_start;
    while cursor < headers_end {
        let line_end = request_head[cursor..headers_end]
            .windows(2)
            .position(|window| window == b"\r\n")?
            + cursor;
        let line = &request_head[cursor..line_end];
        let colon = line.iter().position(|byte| *byte == b':')?;
        let name = &line[..colon];
        let value = trim_ascii_whitespace(&line[colon + 1..]);
        total = total.saturating_add(header_bytes([(name, value)]));
        cursor = line_end + 2;
    }
    Some(total)
}

fn trim_ascii_whitespace(mut value: &[u8]) -> &[u8] {
    while matches!(value.first(), Some(b' ' | b'\t')) {
        value = &value[1..];
    }
    while matches!(value.last(), Some(b' ' | b'\t')) {
        value = &value[..value.len() - 1];
    }
    value
}

fn request_line_summary(request: &[u8]) -> (String, String) {
    let request_line_end = request
        .windows(2)
        .position(|window| window == b"\r\n")
        .unwrap_or(request.len());
    let Ok(request_line) = std::str::from_utf8(&request[..request_line_end]) else {
        return ("<invalid>".to_string(), "<invalid>".to_string());
    };
    let mut parts = request_line.split_ascii_whitespace();
    let method = parts
        .next()
        .filter(|value| Method::from_bytes(value.as_bytes()).is_ok())
        .unwrap_or("<invalid>")
        .to_string();
    let path = parts
        .next()
        .and_then(|target| Uri::try_from(target).ok())
        .map(|uri| normalized_path(uri.path()).to_string())
        .unwrap_or_else(|| "<invalid>".to_string());
    (method, path)
}

async fn reject_oversized_headers(
    mut stream: TcpStream,
    config: &ProxyConfig,
    method: &str,
    path: &str,
    started: Instant,
) {
    let body = bridge_error_body(
        &header_limit_message(),
        &Redactor::new(Vec::<String>::new()),
    );
    let response = format!(
        "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = tokio::time::timeout(
        Duration::from_secs(5),
        stream.write_all(response.as_bytes()),
    )
    .await;
    config.log(&format!(
        "request method={method} path={path} status=400 duration_ms={}",
        started.elapsed().as_millis()
    ));
    let _ = stream.shutdown().await;

    let _ = tokio::time::timeout(Duration::from_secs(1), async {
        let mut discard = [0u8; PREFLIGHT_CHUNK_BYTES];
        while stream.read(&mut discard).await.unwrap_or(0) != 0 {}
    })
    .await;
}

async fn forward_models(State(state): State<Arc<AppState>>, request: Request) -> Response {
    let (parts, _) = request.into_parts();
    let path = parts.uri.path();
    if !is_allowed(parts.method.as_str(), path) || is_unsafe_path(path) {
        return not_found_from_path(&state, path);
    }
    let accept = parts
        .headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok());
    let Some(url) = upstream_url(path, parts.uri.query(), &state.config.upstream_base) else {
        return error_response(&state, StatusCode::BAD_GATEWAY, "upstream url invalid");
    };
    let headers = upstream_headers(&state.config, accept);

    match state.client.get(url).headers(headers).send().await {
        Ok(upstream) => relay_response(&state, upstream, false).await,
        Err(error) => error_response(
            &state,
            StatusCode::BAD_GATEWAY,
            &format!("upstream connect failed: {error}"),
        ),
    }
}

async fn forward_chat(State(state): State<Arc<AppState>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path();
    if !is_allowed(parts.method.as_str(), path) || is_unsafe_path(path) {
        return not_found_from_path(&state, path);
    }

    let chunked = parts
        .headers
        .get(header::TRANSFER_ENCODING)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false);
    if chunked {
        return error_response(
            &state,
            StatusCode::LENGTH_REQUIRED,
            "Transfer-Encoding: chunked is not supported; send Content-Length",
        );
    }

    let body = match axum::body::to_bytes(body, state.config.max_body_bytes).await {
        Ok(body) => body,
        Err(error) => match classify_body_collection_error(&error) {
            BodyCollectionError::TooLarge => {
                return error_response(
                    &state,
                    StatusCode::PAYLOAD_TOO_LARGE,
                    &format!(
                        "request body exceeds {} byte limit",
                        state.config.max_body_bytes
                    ),
                )
            }
            BodyCollectionError::ReadFailure => {
                return error_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    "request body could not be read",
                )
            }
        },
    };

    let streaming = body_marks_stream(&body);
    let accept = parts
        .headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok());
    let Some(url) = upstream_url(path, parts.uri.query(), &state.config.upstream_base) else {
        return error_response(&state, StatusCode::BAD_GATEWAY, "upstream url invalid");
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
        Ok(upstream) => relay_response(&state, upstream, streaming).await,
        Err(error) => error_response(
            &state,
            StatusCode::BAD_GATEWAY,
            &format!("upstream connect failed: {error}"),
        ),
    }
}

async fn relay_response(
    state: &AppState,
    upstream: reqwest::Response,
    streaming: bool,
) -> Response {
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
        let mut response = Response::new(streaming_body(upstream));
        *response.status_mut() = status;
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, content_type);
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        response
            .headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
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
                state,
                StatusCode::BAD_GATEWAY,
                &format!("upstream read failed: {error}"),
            ),
        }
    }
}

fn streaming_body(upstream: reqwest::Response) -> Body {
    // TCP read EOF cannot distinguish a write-half close from a full drop.
    // Cancellation starts when hyper drops this body after a response write fails.
    Body::from_stream(upstream.bytes_stream())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyCollectionError {
    TooLarge,
    ReadFailure,
}

fn classify_body_collection_error(error: &axum::Error) -> BodyCollectionError {
    let mut source = std::error::Error::source(error);
    while let Some(current) = source {
        if current.is::<http_body_util::LengthLimitError>() {
            return BodyCollectionError::TooLarge;
        }
        source = current.source();
    }
    BodyCollectionError::ReadFailure
}

fn not_found_from_path(state: &AppState, path: &str) -> Response {
    error_response(
        state,
        StatusCode::NOT_FOUND,
        &format!("unknown path: {}", normalized_path(path)),
    )
}

fn error_response(state: &AppState, status: StatusCode, message: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        bridge_error_body(message, &state.config.redactor),
    )
        .into_response()
}

fn bridge_error_body(message: &str, redactor: &Redactor) -> String {
    serde_json::json!({
        "error": {"message": redactor.redact(message), "type": "bridge_error"}
    })
    .to_string()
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

    #[test]
    fn proxy_config_defaults_body_limit_to_public_limit() {
        let config = ProxyConfig::new(
            0,
            "http://127.0.0.1".parse().unwrap(),
            "test-agent",
            false,
            Duration::from_secs(1),
            "test-key",
        );

        assert_eq!(config.max_body_bytes, MAX_BODY_BYTES);
    }

    #[tokio::test]
    async fn body_error_classifier_recognizes_length_limit_source() {
        let error = axum::body::to_bytes(Body::from(vec![0u8; 2]), 1)
            .await
            .unwrap_err();

        assert_eq!(
            classify_body_collection_error(&error),
            BodyCollectionError::TooLarge
        );
    }

    #[tokio::test]
    async fn body_error_classifier_rejects_other_read_failures() {
        let stream = futures_util::stream::iter([Err::<bytes::Bytes, _>(io::Error::other(
            "raw body transport detail",
        ))]);
        let error = axum::body::to_bytes(Body::from_stream(stream), 1024)
            .await
            .unwrap_err();

        assert_eq!(
            classify_body_collection_error(&error),
            BodyCollectionError::ReadFailure
        );
    }

    #[tokio::test]
    async fn chat_body_read_failure_returns_generic_400_bridge_error() {
        let config = ProxyConfig::new(
            0,
            "http://127.0.0.1".parse().unwrap(),
            "test-agent",
            false,
            Duration::from_secs(1),
            "test-key",
        );
        let state = Arc::new(AppState {
            config,
            client: reqwest::Client::new(),
        });
        let stream = futures_util::stream::iter([Err::<bytes::Bytes, _>(io::Error::other(
            "raw body transport detail",
        ))]);
        let request = Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .body(Body::from_stream(stream))
            .unwrap();

        let response = forward_chat(State(state), request).await;

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body = std::str::from_utf8(&body).unwrap();
        assert!(!body.contains("raw body transport detail"));
        let payload: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(payload["error"]["type"], "bridge_error");
        assert_eq!(
            payload["error"]["message"],
            "request body could not be read"
        );
    }

    #[tokio::test]
    async fn non_stream_relay_does_not_add_connection_close() {
        let upstream = axum::http::Response::builder()
            .status(StatusCode::CREATED)
            .header(header::CONTENT_TYPE, "application/json")
            .body(reqwest::Body::from(r#"{"ok":true}"#))
            .unwrap()
            .into();

        let config = ProxyConfig::new(
            0,
            "http://127.0.0.1".parse().unwrap(),
            "test-agent",
            false,
            Duration::from_secs(1),
            "test-key",
        );
        let state = AppState {
            config,
            client: reqwest::Client::new(),
        };
        let response = relay_response(&state, upstream, false).await;

        assert_eq!(response.status(), StatusCode::CREATED);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/json"
        );
        assert!(response.headers().get(header::CONNECTION).is_none());
        assert!(response.headers().get(header::CACHE_CONTROL).is_none());
    }

    #[tokio::test]
    async fn preflight_timeout_applies_to_entire_header_collection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let preflight = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            preflight_connection_with_timeout(
                stream,
                Duration::from_millis(100),
                ProxyConfig::new(
                    0,
                    "http://127.0.0.1".parse().unwrap(),
                    "test-agent",
                    false,
                    Duration::from_secs(1),
                    "test-key",
                ),
            )
            .await
        });
        let mut client = TcpStream::connect(address).await.unwrap();
        let writer = tokio::spawn(async move {
            loop {
                if client.write_all(b"X-Probe: a\r\n").await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });

        let result = tokio::time::timeout(Duration::from_secs(1), preflight)
            .await
            .expect("trickled headers must not extend the preflight deadline")
            .unwrap();

        writer.abort();
        assert!(result.is_none());
    }
}
