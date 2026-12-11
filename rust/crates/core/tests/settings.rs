use std::fs;

use goforbuddy_core::settings::{Settings, SettingsError};
use serde_json::{json, Value};

#[test]
fn failed_set_does_not_change_the_auto_write_toggle() {
    let directory = tempfile::tempdir().unwrap();
    let blocker = directory.path().join("not-a-directory");
    fs::write(&blocker, b"blocked").unwrap();
    let path = blocker.join("settings.json");
    let mut settings = Settings::default();

    let result = settings.set_auto_write_work_buddy_config(path, false);

    assert!(result.is_err());
    assert!(settings.auto_write_work_buddy_config());
}

#[test]
fn default_is_true_and_missing_file_loads_without_writing() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");

    let settings = Settings::load(&path).unwrap();

    assert_eq!(settings, Settings::default());
    assert!(settings.auto_write_work_buddy_config());
    assert!(!path.exists());
}

#[test]
fn false_round_trips_through_persisted_set() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    let mut settings = Settings::default();

    settings
        .set_auto_write_work_buddy_config(&path, false)
        .unwrap();

    assert!(!settings.auto_write_work_buddy_config());
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(),
        json!({"autoWriteWorkBuddyConfig": false})
    );
    assert_eq!(Settings::load(path).unwrap(), settings);
}

#[test]
fn malformed_json_returns_the_explicit_invalid_error() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    fs::write(&path, r#"{"autoWriteWorkBuddyConfig":"#).unwrap();

    let error = Settings::load(path).unwrap_err();

    assert!(matches!(error, SettingsError::Invalid(_)));
}

#[test]
fn unknown_fields_are_not_preserved_on_save() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    fs::write(
        &path,
        r#"{"autoWriteWorkBuddyConfig":false,"futureField":"drop me"}"#,
    )
    .unwrap();
    let mut settings = Settings::load(&path).unwrap();

    settings
        .set_auto_write_work_buddy_config(&path, true)
        .unwrap();

    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap(),
        json!({"autoWriteWorkBuddyConfig": true})
    );
}

#[cfg(unix)]
#[test]
fn save_atomically_replaces_the_existing_file() {
    use std::os::unix::fs::MetadataExt;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    fs::write(&path, br#"{"autoWriteWorkBuddyConfig":true}"#).unwrap();
    let previous_inode = fs::metadata(&path).unwrap().ino();
    let settings = Settings::default();

    settings.save(&path).unwrap();

    assert_ne!(fs::metadata(&path).unwrap().ino(), previous_inode);
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[test]
fn failed_save_cleans_up_the_temporary_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    fs::create_dir(&path).unwrap();
    fs::write(path.join("sentinel"), b"unchanged").unwrap();
    let settings = Settings::default();

    let result = settings.save(&path);

    assert!(result.is_err());
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    assert_eq!(fs::read(path.join("sentinel")).unwrap(), b"unchanged");
}

#[cfg(unix)]
#[test]
fn save_creates_and_repairs_owner_only_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    let mut settings = Settings::default();

    settings
        .set_auto_write_work_buddy_config(&path, false)
        .unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    settings
        .set_auto_write_work_buddy_config(&path, true)
        .unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}
