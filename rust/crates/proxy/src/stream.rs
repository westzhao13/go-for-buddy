pub fn body_marks_stream(body: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|value| value.get("stream")?.as_bool())
        .unwrap_or(false)
}
