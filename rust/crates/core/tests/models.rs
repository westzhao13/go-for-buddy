use goforbuddy_core::models::parse_models;

#[test]
fn parses_metadata_and_defaults_like_the_swift_app() {
    let payload = r#"[
      {
        "id": "deepseek-v4.1-flash",
        "name": "DeepSeek V4.1 Flash",
        "type": "chat",
        "limit": {"context": 131072},
        "modalities": {"input": ["text", "image/png"]},
        "capabilities": {"tools": {"supported": true}},
        "recommended_api": "chat-completions"
      },
      {
        "id": "no-type-model"
      }
    ]"#;
    let models = parse_models(payload.as_bytes());
    assert_eq!(models.len(), 2);

    let chat = &models[0];
    assert_eq!(chat.context, 131072);
    assert!(chat.vision);
    assert!(chat.tools);
    assert!(chat.is_chat());

    let bare = &models[1];
    assert_eq!(bare.r#type.as_deref(), None);
    assert_eq!(bare.name, "no-type-model");
    assert_eq!(bare.context, 0);
    assert!(!bare.vision);
    assert!(!bare.tools);
    assert!(!bare.is_chat());
    assert_eq!(bare.recommended_api, "chat-completions");
}

#[test]
fn skips_entries_without_an_id() {
    let models = parse_models(br#"[{"name":"no id"},{"id":"ok"}]"#);
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "ok");
}
