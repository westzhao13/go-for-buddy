use url::Url;

pub fn upstream_url(path: &str, query: Option<&str>, base: &Url) -> Option<Url> {
    let suffix = path.strip_prefix("/v1").unwrap_or(path);
    let mut url = base.clone();
    let base_path = url.path().trim_end_matches('/');
    url.set_path(&format!("{base_path}{suffix}"));
    if let Some(query) = query.filter(|query| !query.is_empty()) {
        url.set_query(Some(query));
    } else {
        url.set_query(None);
    }
    Some(url)
}
