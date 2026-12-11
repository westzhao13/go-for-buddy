use std::{fs, path::Path};

use goforbuddy_core::models::parse_models;

fn catalog_fixture() -> serde_json::Value {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/contracts/models_fixtures.json");
    let data = fs::read_to_string(path).expect("model catalog fixture must be readable");
    serde_json::from_str(&data).expect("model catalog fixture must be valid JSON")
}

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

#[test]
fn data_wrapped_shape_parses_the_catalog_fixture() {
    let fixture = catalog_fixture();
    let payload = serde_json::to_vec(&fixture).unwrap();
    let models = parse_models(&payload);

    assert_eq!(models.len(), 37);
    assert_eq!(models[0].id, "deepseek-v4.1-flash");
    assert_eq!(models[0].name, "DeepSeek V4.1 Flash 1017");
    assert_eq!(models[0].context, 1_000_000);
    assert!(models[0].vision);
    assert!(models[0].tools);
    assert_eq!(models[0].quota_usd, Some(100));
    assert!(models[0].is_chat());
}

#[test]
fn bare_array_shape_parses_the_catalog_fixture() {
    let fixture = catalog_fixture();
    let payload = serde_json::to_vec(&fixture["data"]).unwrap();
    let models = parse_models(&payload);

    assert_eq!(models.len(), 37);
    assert_eq!(models[0].id, "deepseek-v4.1-flash");
    assert_eq!(models[0].context, 1_000_000);
    assert_eq!(
        models[28].id, "text-embedding-3-small",
        "catalog retains non-chat model types"
    );
}

#[test]
fn data_not_array_is_empty() {
    let models = parse_models(br#"{"object":"list","data":{"id":"not-an-array"}}"#);
    assert!(models.is_empty());
}
