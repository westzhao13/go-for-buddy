use std::fs;

use goforbuddy_core::config::{parse_providers, validate, ConfigStore};
use goforbuddy_core::provider::ProviderProfile;

const VALID_V2: &str = r#"{
  "version": 2,
  "providers": [
    {
      "id": "opencode-go",
      "kind": "preset",
      "name": "OpenCode Go",
      "vendor": "OpenCode Go",
      "upstreamBaseURL": "https://opencode.ai/inference/go/openai/v1",
      "injectSessionHeader": true,
      "userAgent": "opencode-go-bridge/1.0 (WorkBuddy)",
      "clientAPIKey": "bridge",
      "customModels": null
    }
  ]
}"#;

#[test]
fn parses_valid_v2_document() {
    let providers = parse_providers(VALID_V2.as_bytes()).expect("valid v2 must parse");
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0].id, "opencode-go");
    assert_eq!(
        providers[0].upstream_base_url,
        "https://opencode.ai/inference/go/openai/v1"
    );
    assert_eq!(
        providers[0].user_agent,
        "opencode-go-bridge/1.0 (WorkBuddy)"
    );
}

#[test]
fn rejects_unsupported_version_instead_of_falling_back() {
    let bad = VALID_V2.replace("\"version\": 2", "\"version\": 3");
    assert!(parse_providers(bad.as_bytes()).is_err());
}

#[test]
fn rejects_corrupt_json_instead_of_falling_back() {
    assert!(parse_providers(b"{ broken").is_err());
}

#[test]
fn validation_rejects_duplicate_ids() {
    let first = ProviderProfile::opencode_go();
    let duplicate = first.clone();
    let errors = validate(&[first, duplicate], 8787);
    assert!(errors
        .iter()
        .any(|error| error.contains("duplicate provider id")));
}

#[test]
fn validation_rejects_upstream_loop() {
    let mut profile = ProviderProfile::opencode_go();
    profile.kind = goforbuddy_core::provider::ProviderKind::Custom;
    profile.upstream_base_url = "http://127.0.0.1:8787/v1".to_string();
    let errors = validate(&[profile], 8787);
    assert!(errors.iter().any(|error| error.contains("proxy itself")));
}

fn loopback_profile(port: u16) -> ProviderProfile {
    let mut profile = ProviderProfile::opencode_go();
    profile.kind = goforbuddy_core::provider::ProviderKind::Custom;
    profile.upstream_base_url = format!("http://127.0.0.1:{port}/v1");
    profile
}

#[test]
fn validation_rejects_tampered_preset() {
    let mut profile = ProviderProfile::opencode_go();
    profile.user_agent = "spoofed-agent/1.0".to_string();
    let errors = validate(&[profile], 8787);
    assert!(errors.iter().any(|error| error.contains("read-only")));
}

#[test]
fn store_roundtrips_and_reports_missing_active_provider() {
    let directory = tempfile::tempdir().expect("tempdir");
    let store = ConfigStore::new(directory.path().to_path_buf(), 8787);

    store.save(&[ProviderProfile::opencode_go()]).expect("save");
    let loaded = store.load().expect("reload");
    assert_eq!(loaded.len(), 1);

    let raw = fs::read_to_string(directory.path().join("providers.json")).unwrap();
    assert!(raw.contains("\"version\": 2"), "saved schema stays v2");

    store.set_active("opencode-go").expect("activate");
    let active = store.active().expect("active provider");
    assert_eq!(active.id, "opencode-go");

    fs::write(
        directory.path().join("active-provider.json"),
        r#"{"id":"missing"}"#,
    )
    .unwrap();
    assert!(store.active().is_err(), "missing active id must be visible");
}

#[test]
fn port_9000_rejects_self_loop_only() {
    let directory = tempfile::tempdir().expect("tempdir");
    let profile = loopback_profile(9000);

    let same_port = ConfigStore::new(directory.path().to_path_buf(), 9000);
    let error = same_port
        .save(std::slice::from_ref(&profile))
        .expect_err("self-loop must be rejected");
    assert!(error.to_string().contains("proxy itself"));

    let other_port = ConfigStore::new(directory.path().to_path_buf(), 8787);
    other_port
        .save(&[profile])
        .expect("loopback on another port is allowed");
}

#[test]
fn port_8787_allowed_when_running_9000() {
    let directory = tempfile::tempdir().expect("tempdir");
    let profile = loopback_profile(8787);
    let store = ConfigStore::new(directory.path().to_path_buf(), 9000);

    store
        .save(&[profile])
        .expect("different loopback port is valid");
    let loaded = store.load().expect("configured port is used on reload");
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].upstream_base_url, "http://127.0.0.1:8787/v1");
}
