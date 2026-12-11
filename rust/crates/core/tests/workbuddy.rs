use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use goforbuddy_core::{
    models::ModelInfo,
    provider::{ProviderKind, ProviderProfile},
    settings::Settings,
    workbuddy::{
        auto_write_after_proxy_start, is_installed, require_installed, WorkBuddyConfig,
        WorkBuddyError,
    },
};
use serde_json::{json, Value};
use unicode_segmentation::UnicodeSegmentation;

fn profile(id: &str, vendor: &str) -> ProviderProfile {
    ProviderProfile {
        id: id.to_string(),
        kind: ProviderKind::Custom,
        name: id.to_string(),
        vendor: vendor.to_string(),
        upstream_base_url: "https://example.invalid/v1".to_string(),
        inject_session_header: false,
        user_agent: "test-agent".to_string(),
        client_api_key: "sk-profile-secret-value".to_string(),
        custom_models: None,
    }
}

fn model(id: &str, name: &str) -> ModelInfo {
    ModelInfo {
        id: id.to_string(),
        name: name.to_string(),
        r#type: Some("chat".to_string()),
        context: 128_000,
        vision: true,
        tools: true,
        quota_usd: None,
        limited_regions: false,
        training_required: false,
        recommended_api: "chat-completions".to_string(),
    }
}

fn writer(path: &Path) -> WorkBuddyConfig {
    WorkBuddyConfig::new(path.to_path_buf(), vec![ProviderProfile::opencode_go()])
}

fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn rows(document: &Value) -> &Vec<Value> {
    document["models"].as_array().unwrap()
}

fn backup_count(path: &Path) -> usize {
    fs::read_dir(path.parent().unwrap())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("models.json.bak-")
        })
        .count()
}

struct CurrentDirectoryGuard {
    previous: PathBuf,
}

impl Drop for CurrentDirectoryGuard {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.previous);
    }
}

fn enter_directory(path: &Path) -> CurrentDirectoryGuard {
    let previous = std::env::current_dir().unwrap();
    std::env::set_current_dir(path).unwrap();
    CurrentDirectoryGuard { previous }
}

#[test]
fn first_write_creates_the_object_shape() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    let report = writer(&path)
        .write(
            &[model("model-a", "Model A")],
            &ProviderProfile::opencode_go(),
            8787,
        )
        .unwrap();

    assert_eq!(report.written, 1);
    assert_eq!(report.preserved, 0);
    assert_eq!(report.path, path);
    assert_eq!(report.backup_path, None);

    let document: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(document.get("models").unwrap().is_array());
    let row = &rows(&document)[0];
    assert_eq!(row["id"], "model-a");
    assert_eq!(row["name"], "Model A (Go)");
    assert_eq!(row["vendor"], "OpenCode Go");
    assert_eq!(row["providerId"], "opencode-go");
    assert_eq!(row["apiKey"], "bridge");
    assert_eq!(row["url"], "http://127.0.0.1:8787/v1/chat/completions");
    assert_eq!(row["supportsToolCall"], true);
    assert_eq!(row["supportsImages"], true);
    assert_eq!(row.as_object().unwrap().len(), 8);
}

#[test]
fn generated_entry_keys_are_swift_sorted_in_both_shapes() {
    for (label, existing) in [
        ("object", r#"{"models":[{"providerId":"opencode-go"}]}"#),
        ("array", r#"[{"providerId":"opencode-go"}]"#),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("models.json");
        write(&path, existing);

        writer(&path)
            .write(
                &[model("model-a", "Model A")],
                &ProviderProfile::opencode_go(),
                8787,
            )
            .unwrap();

        let raw = fs::read_to_string(&path).unwrap();
        let positions = [
            raw.find("\"apiKey\":").unwrap(),
            raw.find("\"id\":").unwrap(),
            raw.find("\"name\":").unwrap(),
            raw.find("\"providerId\":").unwrap(),
            raw.find("\"supportsImages\":").unwrap(),
            raw.find("\"supportsToolCall\":").unwrap(),
            raw.find("\"url\":").unwrap(),
            raw.find("\"vendor\":").unwrap(),
        ];
        assert!(
            positions.windows(2).all(|window| window[0] < window[1]),
            "{label} entry keys must be emitted in Swift sorted order"
        );
    }
}

#[test]
fn write_requires_the_active_profile_to_be_managed() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    let unmanaged = profile("unmanaged", "Unmanaged");

    let error = writer(&path)
        .write(&[model("model-a", "Model A")], &unmanaged, 8787)
        .unwrap_err();

    assert!(matches!(error, WorkBuddyError::UnmanagedProvider));
    assert!(!path.exists());
}

#[test]
fn write_then_restore_removes_the_rows_write_created() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    let config = WorkBuddyConfig::new(path.clone(), vec![ProviderProfile::opencode_go()]);

    config
        .write(
            &[model("model-a", "Model A")],
            &ProviderProfile::opencode_go(),
            8787,
        )
        .unwrap();
    assert!(config.has_managed_entries());

    let removed = config.restore().unwrap();

    assert_eq!(removed, 1);
    assert!(!config.has_managed_entries());
    let document: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(document, json!({"models":[]}));
}

#[test]
fn object_writes_intentionally_drop_extra_top_level_fields_like_swift() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    write(
        &path,
        r#"{"models":[{"id":"old","providerId":"opencode-go"}],"schemaVersion":1}"#,
    );

    writer(&path)
        .write(
            &[model("model-a", "Model A")],
            &ProviderProfile::opencode_go(),
            8787,
        )
        .unwrap();

    let document: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        document,
        json!({"models": [
            {
                "apiKey": "bridge",
                "id": "model-a",
                "name": "Model A (Go)",
                "providerId": "opencode-go",
                "supportsImages": true,
                "supportsToolCall": true,
                "url": "http://127.0.0.1:8787/v1/chat/completions",
                "vendor": "OpenCode Go"
            }
        ]})
    );
}

#[test]
fn writes_replace_own_rows_and_preserve_foreign_rows_in_each_shape() {
    for (label, existing) in [
        (
            "object",
            json!({"models": [
                {"providerId": "opencode-go", "id": "old"},
                {"id": "foreign", "vendor": "Other", "extra": {"kept": true}}
            ]}),
        ),
        (
            "array",
            json!([
                {"providerId": "opencode-go", "id": "old"},
                {"id": "foreign", "vendor": "Other", "extra": {"kept": true}}
            ]),
        ),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("models.json");
        write(&path, &existing.to_string());
        let expected_foreign = if label == "object" {
            existing["models"][1].clone()
        } else {
            existing[1].clone()
        };

        let report = writer(&path)
            .write(
                &[model("new", "New")],
                &ProviderProfile::opencode_go(),
                9000,
            )
            .unwrap();
        assert_eq!(report.written, 1, "{label}");
        assert_eq!(report.preserved, 1, "{label}");
        assert!(report
            .backup_path
            .as_deref()
            .and_then(Path::to_str)
            .unwrap()
            .starts_with(directory.path().join("models.json.bak-").to_str().unwrap()));

        let document: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let items = match &document {
            Value::Object(_) => rows(&document),
            Value::Array(items) => items,
            other => panic!("unexpected document shape: {other}"),
        };
        assert_eq!(items.len(), 2, "{label}");
        assert_eq!(items[0]["id"], "new", "{label}");
        assert_eq!(items[1], expected_foreign, "{label}");
    }
}

#[test]
fn writes_adopt_legacy_rows_with_a_matching_vendor() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    let existing = json!([
        {"id": "legacy", "vendor": "OpenCode Go"},
        {"id": "foreign", "vendor": "Other"}
    ]);
    write(&path, &existing.to_string());

    let report = writer(&path)
        .write(
            &[model("new", "New")],
            &ProviderProfile::opencode_go(),
            8787,
        )
        .unwrap();

    assert_eq!(report.preserved, 1);
    let document: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let items = document.as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["id"], "new");
    assert_eq!(items[1]["id"], "foreign");
}

#[test]
fn an_empty_model_list_is_rejected_without_touching_the_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    let original = r#"[{"id":"foreign","vendor":"Other"}]"#;
    write(&path, original);

    let error = writer(&path)
        .write(&[], &ProviderProfile::opencode_go(), 8787)
        .unwrap_err();

    assert!(matches!(error, WorkBuddyError::NoAvailableModels));
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(backup_count(&path), 0);
}

#[test]
fn a_corrupt_file_is_rejected_and_left_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    let original = r#"{"models":[{"broken":"json"}"#;
    write(&path, original);

    let error = writer(&path)
        .write(
            &[model("new", "New")],
            &ProviderProfile::opencode_go(),
            8787,
        )
        .unwrap_err();

    assert!(matches!(error, WorkBuddyError::InvalidFile));
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(backup_count(&path), 0);
}

#[test]
fn backup_rotation_keeps_only_the_five_most_recent_files() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    write(&path, r#"{"models":[]}"#);
    for minute in 0..5 {
        let backup = directory
            .path()
            .join(format!("models.json.bak-20260101T00000{minute}.000Z"));
        fs::write(backup, "old").unwrap();
    }

    writer(&path)
        .write(
            &[model("new", "New")],
            &ProviderProfile::opencode_go(),
            8787,
        )
        .unwrap();

    let names: BTreeSet<String> = fs::read_dir(directory.path())
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().into_string().unwrap())
        .filter(|name| name.starts_with("models.json.bak-"))
        .collect();
    assert_eq!(names.len(), 5);
    assert!(!names.contains("models.json.bak-20260101T000000.000Z"));
}

#[test]
fn backup_rotation_also_works_for_a_relative_target() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    write(&path, r#"{"models":[]}"#);
    for minute in 0..5 {
        let backup = directory
            .path()
            .join(format!("models.json.bak-20260101T01000{minute}.000Z"));
        fs::write(backup, "old").unwrap();
    }

    let _directory_guard = enter_directory(directory.path());
    let result = writer(Path::new("models.json")).write(
        &[model("new", "New")],
        &ProviderProfile::opencode_go(),
        8787,
    );
    result.unwrap();

    let names: BTreeSet<String> = fs::read_dir(directory.path())
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().into_string().unwrap())
        .filter(|name| name.starts_with("models.json.bak-"))
        .collect();
    assert_eq!(names.len(), 5);
    assert!(!names.contains("models.json.bak-20260101T010000.000Z"));
}

#[test]
fn successful_writes_read_back_and_validate_the_document_shape() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    writer(&path)
        .write(
            &[model("model-a", "Model A")],
            &ProviderProfile::opencode_go(),
            1234,
        )
        .unwrap();

    let raw = fs::read_to_string(&path).unwrap();
    let document: Value = serde_json::from_str(&raw).unwrap();
    assert!(document.get("models").unwrap().is_array());
    assert!(raw.contains("  \"models\": ["));
    assert!(raw.contains("    \"apiKey\": \"bridge\""));
}

#[test]
fn restore_removes_every_managed_row_and_keeps_foreign_rows() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    let second = profile("second", "Second");
    let existing = json!([
        {"id": "current", "providerId": "opencode-go"},
        {"id": "legacy", "vendor": "OpenCode Go"},
        {"id": "second", "providerId": "second"},
        {"id": "foreign", "providerId": "other", "vendor": "Other"}
    ]);
    write(&path, &existing.to_string());
    let config = WorkBuddyConfig::new(path.clone(), vec![ProviderProfile::opencode_go(), second]);
    assert!(config.has_managed_entries());

    let removed = config.restore().unwrap();

    assert_eq!(removed, 3);
    let document: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(document, json!([existing[3]]));
    assert!(!config.has_managed_entries());
    assert_eq!(backup_count(&path), 1);
}

#[test]
fn restore_with_nothing_managed_fails_without_touching_the_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    let original = r#"{"models":[{"id":"foreign","vendor":"Other"}]}"#;
    write(&path, original);
    let config = writer(&path);
    assert!(!config.has_managed_entries());

    let error = config.restore().unwrap_err();

    assert!(matches!(error, WorkBuddyError::NothingManaged));
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(backup_count(&path), 0);
}

#[test]
fn restore_on_a_missing_file_reports_missing_config() {
    let directory = tempfile::tempdir().unwrap();
    let config = writer(&directory.path().join("models.json"));

    assert!(!config.has_managed_entries());
    assert!(matches!(
        config.restore().unwrap_err(),
        WorkBuddyError::MissingConfig
    ));
}

#[test]
fn installation_gate_requires_at_least_one_existing_candidate() {
    let directory = tempfile::tempdir().unwrap();
    let first = directory.path().join("WorkBuddy");
    let second = directory.path().join(".workbuddy");
    let missing = directory.path().join("missing");

    assert!(!is_installed(std::iter::empty::<PathBuf>()));
    assert!(!is_installed([missing.clone()]));
    assert!(matches!(
        require_installed(std::iter::empty::<PathBuf>()).unwrap_err(),
        WorkBuddyError::NotInstalled
    ));

    fs::create_dir(&first).unwrap();
    assert!(is_installed([first.clone(), second.clone()]));

    fs::create_dir(&second).unwrap();
    assert!(is_installed([missing.clone(), second.clone()]));
    assert!(require_installed([missing, second]).is_ok());

    let error = require_installed([directory.path().join("not-installed")]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "未安装 WorkBuddy，代理未启动；请先安装 WorkBuddy"
    );
}

#[test]
fn disabled_auto_write_does_not_read_or_modify_invalid_workbuddy_config() {
    let directory = tempfile::tempdir().unwrap();
    let workbuddy_directory = directory.path().join("WorkBuddy");
    fs::create_dir(&workbuddy_directory).unwrap();
    let path = workbuddy_directory.join("models.json");
    let original = br#"{"models":["#;
    fs::write(&path, original).unwrap();
    let mut settings = Settings::default();
    settings
        .set_auto_write_work_buddy_config(directory.path().join("settings.json"), false)
        .unwrap();
    let config = writer(&path);

    let report = auto_write_after_proxy_start(
        &settings,
        &config,
        &[model("model-a", "Model A")],
        &ProviderProfile::opencode_go(),
        8787,
    )
    .unwrap();

    assert_eq!(report, None);
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(fs::read_dir(&workbuddy_directory).unwrap().count(), 1);
}

#[test]
fn enabled_auto_write_then_manual_restore_preserves_foreign_rows() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    let foreign = json!({"id": "foreign", "vendor": "Other", "extra": {"kept": true}});
    write(&path, &json!({"models": [foreign.clone()]}).to_string());
    let config = writer(&path);
    let settings = Settings::default();

    let report = auto_write_after_proxy_start(
        &settings,
        &config,
        &[model("model-a", "Model A")],
        &ProviderProfile::opencode_go(),
        8787,
    )
    .unwrap()
    .unwrap();

    assert_eq!(report.written, 1);
    assert_eq!(report.preserved, 1);
    assert!(config.has_managed_entries());
    assert_eq!(config.restore().unwrap(), 1);
    let document: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(document, json!({"models": [foreign]}));
    assert!(!config.has_managed_entries());
}

#[test]
fn enabled_auto_write_retains_empty_models_and_unmanaged_provider_errors() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    let config = writer(&path);
    let settings = Settings::default();

    let empty_error = auto_write_after_proxy_start(
        &settings,
        &config,
        &[],
        &ProviderProfile::opencode_go(),
        8787,
    )
    .unwrap_err();
    let unmanaged_error = auto_write_after_proxy_start(
        &settings,
        &config,
        &[model("model-a", "Model A")],
        &profile("unmanaged", "Unmanaged"),
        8787,
    )
    .unwrap_err();

    assert!(matches!(empty_error, WorkBuddyError::NoAvailableModels));
    assert!(matches!(unmanaged_error, WorkBuddyError::UnmanagedProvider));
    assert!(!path.exists());
}

#[test]
fn preset_display_names_are_capped_at_24_characters() {
    let long_name = "一234567890123456789012345";
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    writer(&path)
        .write(
            &[model("long", long_name)],
            &ProviderProfile::opencode_go(),
            8787,
        )
        .unwrap();

    let document: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let name = rows(&document)[0]["name"].as_str().unwrap();
    assert_eq!(name.chars().count(), 24);
    assert!(name.ends_with(" (Go)"));
    assert!(name.contains('…'));
}

#[test]
fn preset_display_names_cap_extended_graphemes_at_24() {
    let ascii_prefix = "12345678901234567890123";
    let split_at_family_boundary = format!("{}👨‍👩‍👧‍👦{}", "a".repeat(17), "bcdef");
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    writer(&path)
        .write(
            &[
                model("ascii-prefix", &format!("{ascii_prefix}👨‍👩‍👧‍👦")),
                model("family-boundary", &split_at_family_boundary),
            ],
            &ProviderProfile::opencode_go(),
            8787,
        )
        .unwrap();

    let document: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let expected = ["123456789012345678… (Go)", "aaaaaaaaaaaaaaaaa👨‍👩‍👧‍👦… (Go)"];
    for (row, expected) in rows(&document).iter().zip(expected) {
        let name = row["name"].as_str().unwrap();
        assert_eq!(name, expected);
        assert_eq!(name.graphemes(true).count(), 24);
        assert!(name.ends_with(" (Go)"));
        assert!(name.contains('…'));
    }
}

#[test]
fn generated_output_never_contains_provider_secrets() {
    let mut preset = ProviderProfile::opencode_go();
    preset.client_api_key = "sk-live-profile-secret-123456".to_string();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    writer(&path)
        .write(&[model("model-a", "Model A")], &preset, 8787)
        .unwrap();

    let raw = fs::read_to_string(&path).unwrap();
    assert!(!raw.contains("sk-live-profile-secret-123456"));
    assert!(!raw.contains("clientAPIKey"));
    assert!(raw.contains("\"apiKey\": \"bridge\""));
}

#[test]
fn config_debug_output_redacts_managed_profiles_and_client_keys() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    let managed = profile("managed-private-provider", "Private Vendor");
    let client_api_key = managed.client_api_key.clone();
    let config = WorkBuddyConfig::new(path, vec![managed]);

    let debug = format!("{config:?}");

    assert!(debug.contains("WorkBuddyConfig"));
    assert!(!debug.contains("managed-private-provider"));
    assert!(!debug.contains("Private Vendor"));
    assert!(!debug.contains("https://example.invalid/v1"));
    assert!(!debug.contains(&client_api_key));
    assert!(!debug.contains("client_api_key"));
    assert!(!debug.contains("clientAPIKey"));
}
