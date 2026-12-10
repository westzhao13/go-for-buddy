use axum::http::{header, HeaderMap, HeaderValue};

use crate::server::ProxyConfig;

pub fn upstream_headers(config: &ProxyConfig, accept: Option<&str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if !config.api_key.is_empty() {
        if let Ok(value) = HeaderValue::from_str(&format!("Bearer {}", config.api_key)) {
            headers.insert(header::AUTHORIZATION, value);
        }
    }
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(
        header::ACCEPT,
        HeaderValue::from_str(accept.unwrap_or("application/json"))
            .unwrap_or_else(|_| HeaderValue::from_static("application/json")),
    );
    if let Ok(value) = HeaderValue::from_str(&config.user_agent) {
        headers.insert(header::USER_AGENT, value);
    }

    // Only the controlled headers above travel upstream. Everything else from
    // the client is intentionally dropped (docs/contracts/http.md).
    headers
}
