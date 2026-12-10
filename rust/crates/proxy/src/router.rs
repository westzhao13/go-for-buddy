pub const HEALTH_BODY: &str = r#"{"ok":true,"bridge":"opencode-go"}"#;

pub fn normalized_path(path: &str) -> &str {
    path.split('?').next().unwrap_or(path)
}

pub fn is_unsafe_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower.contains("..") || lower.contains("//") || lower.contains("%2e") {
        return true;
    }
    percent_decode(path)
        .map(|decoded| decoded.contains("..") || decoded.contains("//"))
        .unwrap_or(false)
}

pub fn is_allowed(method: &str, path: &str) -> bool {
    let normalized = normalized_path(path);
    if is_unsafe_path(normalized) {
        return false;
    }
    match method {
        "GET" => normalized == "/v1/models",
        "POST" => normalized == "/v1/chat/completions",
        _ => false,
    }
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let high = (bytes[index + 1] as char).to_digit(16)?;
            let low = (bytes[index + 2] as char).to_digit(16)?;
            output.push((high * 16 + low) as u8);
            index += 3;
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(output).ok()
}
