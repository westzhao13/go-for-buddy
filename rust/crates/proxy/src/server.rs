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
use axum::extract::{Extension, Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::serve::Listener;
use axum::Router;
use futures_util::StreamExt;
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
use tokio::sync::{mpsc, watch, Semaphore};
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
        Self {
            port,
            upstream_base,
            user_agent: user_agent.into(),
            inject_session_header,
            timeout,
            api_key: api_key.into(),
            max_body_bytes: MAX_BODY_BYTES,
            log: None,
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

#[derive(Clone)]
struct DownstreamDisconnect {
    disconnected: watch::Receiver<bool>,
}

impl DownstreamDisconnect {
    async fn changed(&mut self) {
        if *self.disconnected.borrow() {
            return;
        }
        let _ = self.disconnected.changed().await;
    }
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

/// Serves exactly one HTTP/1 request per accepted TCP connection.
///
/// `PrefetchedStream` exposes EOF after the first request head and its declared
/// `Content-Length` body, so clients must open a fresh connection for each
/// request. This keeps request framing deterministic while retaining the
/// preflight JSON error for oversized first heads.
pub async fn serve(listener: TcpListener, config: ProxyConfig) -> Result<(), ServeError> {
    let mut listener = PreflightListener::new(listener)?;
    let connection_log_config = config.clone();
    let app = router(config);
    loop {
        let (stream, _) = listener.accept().await;
        let disconnect = stream.downstream_disconnect();
        let app = app.clone().layer(Extension(disconnect));
        let connection_log_config = connection_log_config.clone();
        tokio::spawn(async move {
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
    let header_bytes = header_bytes(
        request
            .headers()
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_bytes())),
    );
    if !within_header_limit(header_bytes) {
        return error_response(StatusCode::BAD_REQUEST, &header_limit_message());
    }

    next.run(request).await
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
    reader: Option<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    prefix: Vec<u8>,
    offset: usize,
    remaining_body: usize,
    disconnect: DownstreamDisconnect,
    disconnect_sender: watch::Sender<bool>,
    disconnect_monitor: Option<JoinHandle<()>>,
}

impl PrefetchedStream {
    fn new(stream: TcpStream, mut prefix: Vec<u8>) -> Self {
        let request_end = request_extent(&prefix).unwrap_or(prefix.len());
        let remaining_body = request_end.saturating_sub(prefix.len());
        prefix.truncate(request_end);
        let (reader, writer) = stream.into_split();
        let (disconnect_sender, disconnected) = watch::channel(false);
        let mut stream = Self {
            reader: Some(reader),
            writer,
            prefix,
            offset: 0,
            remaining_body,
            disconnect: DownstreamDisconnect { disconnected },
            disconnect_sender,
            disconnect_monitor: None,
        };
        if remaining_body == 0 {
            stream.start_disconnect_monitor();
        }
        stream
    }

    fn downstream_disconnect(&self) -> DownstreamDisconnect {
        self.disconnect.clone()
    }

    fn start_disconnect_monitor(&mut self) {
        if self.disconnect_monitor.is_some() {
            return;
        }
        let Some(mut reader) = self.reader.take() else {
            self.disconnect_sender.send_replace(true);
            return;
        };
        let disconnect_sender = self.disconnect_sender.clone();
        self.disconnect_monitor = Some(tokio::spawn(async move {
            let mut discard = [0u8; PREFLIGHT_CHUNK_BYTES];
            loop {
                match reader.read(&mut discard).await {
                    Ok(0) | Err(_) => {
                        disconnect_sender.send_replace(true);
                        break;
                    }
                    Ok(_) => {}
                }
            }
        }));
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
            if this.offset == this.prefix.len() && this.remaining_body == 0 {
                this.start_disconnect_monitor();
            }
            return Poll::Ready(Ok(()));
        }

        if this.remaining_body == 0 {
            this.start_disconnect_monitor();
            return Poll::Ready(Ok(()));
        }

        let Some(reader) = this.reader.as_mut() else {
            return Poll::Ready(Err(io::Error::new(
                ErrorKind::BrokenPipe,
                "request reader is managed by the disconnect monitor",
            )));
        };
        let count_limit = this.remaining_body.min(buffer.remaining());
        let mut limited = ReadBuf::new(buffer.initialize_unfilled_to(count_limit));
        match Pin::new(reader).poll_read(context, &mut limited) {
            Poll::Ready(Ok(())) => {
                let count = limited.filled().len();
                this.remaining_body -= count;
                buffer.advance(count);
                if this.remaining_body == 0 {
                    this.start_disconnect_monitor();
                }
                Poll::Ready(Ok(()))
            }
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
        }
    }
}

impl Drop for PrefetchedStream {
    fn drop(&mut self) {
        if let Some(monitor) = self.disconnect_monitor.take() {
            monitor.abort();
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
    fn new(listener: TcpListener) -> Result<Self, ServeError> {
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
                        preflights.spawn(async move {
                            let _permit = permit;
                            if let Some(stream) = preflight_connection(stream).await {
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

async fn preflight_connection(stream: TcpStream) -> Option<PrefetchedStream> {
    preflight_connection_with_timeout(stream, PREFLIGHT_TIMEOUT).await
}

async fn preflight_connection_with_timeout(
    stream: TcpStream,
    timeout: Duration,
) -> Option<PrefetchedStream> {
    let collection = async move {
        let mut stream = stream;
        let mut prefix = Vec::with_capacity(PREFLIGHT_CHUNK_BYTES);
        loop {
            if let Some(end) = find_header_end(&prefix) {
                match raw_header_bytes(&prefix[..end]) {
                    Some(bytes) if !within_header_limit(bytes) => {
                        reject_oversized_headers(stream).await;
                        return None;
                    }
                    Some(_) | None => return Some(PrefetchedStream::new(stream, prefix)),
                }
            }

            if prefix.len() >= PREFLIGHT_BUFFER_LIMIT {
                reject_oversized_headers(stream).await;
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

async fn reject_oversized_headers(mut stream: TcpStream) {
    let body = bridge_error_body(&header_limit_message());
    let response = format!(
        "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = tokio::time::timeout(
        Duration::from_secs(5),
        stream.write_all(response.as_bytes()),
    )
    .await;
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
            relay_response(upstream, false, None).await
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

async fn forward_chat(
    State(state): State<Arc<AppState>>,
    disconnect: Option<Extension<DownstreamDisconnect>>,
    request: Request,
) -> Response {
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

    let body = match axum::body::to_bytes(body, state.config.max_body_bytes).await {
        Ok(body) => body,
        Err(_) => {
            return error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                &format!(
                    "request body exceeds {} byte limit",
                    state.config.max_body_bytes
                ),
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
            relay_response(
                upstream,
                streaming,
                disconnect.map(|Extension(disconnect)| disconnect),
            )
            .await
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

async fn relay_response(
    upstream: reqwest::Response,
    streaming: bool,
    disconnect: Option<DownstreamDisconnect>,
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
        let mut response = Response::new(streaming_body(upstream, disconnect));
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
                StatusCode::BAD_GATEWAY,
                &format!("upstream read failed: {error}"),
            ),
        }
    }
}

fn streaming_body(upstream: reqwest::Response, disconnect: Option<DownstreamDisconnect>) -> Body {
    let chunks = upstream.bytes_stream();
    let Some(disconnect) = disconnect else {
        return Body::from_stream(chunks);
    };
    let stream = futures_util::stream::unfold(
        (chunks, disconnect),
        |(mut chunks, mut disconnect)| async move {
            tokio::select! {
                biased;
                _ = disconnect.changed() => None,
                chunk = chunks.next() => {
                    chunk.map(|chunk| (chunk, (chunks, disconnect)))
                }
            }
        },
    );
    Body::from_stream(stream)
}

fn not_found_from_path(path: &str) -> Response {
    error_response(
        StatusCode::NOT_FOUND,
        &format!("unknown path: {}", normalized_path(path)),
    )
}

fn error_response(status: StatusCode, message: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        bridge_error_body(message),
    )
        .into_response()
}

fn bridge_error_body(message: &str) -> String {
    serde_json::json!({
        "error": {"message": message, "type": "bridge_error"}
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
    async fn non_stream_relay_does_not_add_connection_close() {
        let upstream = axum::http::Response::builder()
            .status(StatusCode::CREATED)
            .header(header::CONTENT_TYPE, "application/json")
            .body(reqwest::Body::from(r#"{"ok":true}"#))
            .unwrap()
            .into();

        let response = relay_response(upstream, false, None).await;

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
            preflight_connection_with_timeout(stream, Duration::from_millis(100)).await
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
