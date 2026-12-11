use std::collections::BTreeMap;
use std::path::Path;

use goforbuddy_core::paths::{resolve, PathsError};

fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

#[test]
fn windows_paths_use_the_windows_environment() {
    let environment = env(&[
        ("APPDATA", r"C:\Users\Test\AppData\Roaming"),
        ("LOCALAPPDATA", r"C:\Users\Test\AppData\Local"),
        ("USERPROFILE", r"C:\Users\Test"),
    ]);

    let paths = resolve(true, &environment).unwrap();

    assert_eq!(
        paths.config_dir,
        Path::new(r"C:\Users\Test\AppData\Roaming\GoForBuddy")
    );
    assert_eq!(
        paths.log_dir,
        Path::new(r"C:\Users\Test\AppData\Local\GoForBuddy\logs")
    );
    assert_eq!(
        paths.workbuddy_models_path,
        Path::new(r"C:\Users\Test\.workbuddy\models.json")
    );
    assert_eq!(
        paths.settings_path(),
        paths.config_dir.join("settings.json")
    );
}

#[test]
fn windows_overrides_win_over_platform_defaults() {
    let environment = env(&[
        ("APPDATA", r"C:\Users\Test\AppData\Roaming"),
        ("LOCALAPPDATA", r"C:\Users\Test\AppData\Local"),
        ("USERPROFILE", r"C:\Users\Test"),
        ("GOFORBUDDY_DATA_DIR", r"D:\Injected\Data"),
        ("GOFORBUDDY_LOG_DIR", r"D:\Injected\Logs"),
    ]);

    let paths = resolve(true, &environment).unwrap();

    assert_eq!(paths.config_dir, Path::new(r"D:\Injected\Data"));
    assert_eq!(paths.log_dir, Path::new(r"D:\Injected\Logs"));
    assert_eq!(
        paths.workbuddy_models_path,
        Path::new(r"C:\Users\Test\.workbuddy\models.json")
    );
}

#[test]
fn windows_data_override_does_not_require_appdata() {
    let environment = env(&[
        ("LOCALAPPDATA", r"C:\Users\Test\AppData\Local"),
        ("USERPROFILE", r"C:\Users\Test"),
        ("GOFORBUDDY_DATA_DIR", r"D:\Injected\Data"),
    ]);

    let paths = resolve(true, &environment).unwrap();

    assert_eq!(paths.config_dir, Path::new(r"D:\Injected\Data"));
    assert_eq!(
        paths.log_dir,
        Path::new(r"C:\Users\Test\AppData\Local\GoForBuddy\logs")
    );
}

#[test]
fn windows_log_override_does_not_require_localappdata() {
    let environment = env(&[
        ("APPDATA", r"C:\Users\Test\AppData\Roaming"),
        ("USERPROFILE", r"C:\Users\Test"),
        ("GOFORBUDDY_LOG_DIR", r"D:\Injected\Logs"),
    ]);

    let paths = resolve(true, &environment).unwrap();

    assert_eq!(
        paths.config_dir,
        Path::new(r"C:\Users\Test\AppData\Roaming\GoForBuddy")
    );
    assert_eq!(paths.log_dir, Path::new(r"D:\Injected\Logs"));
}

#[test]
fn windows_overrides_still_require_userprofile() {
    let environment = env(&[
        ("GOFORBUDDY_DATA_DIR", r"D:\Injected\Data"),
        ("GOFORBUDDY_LOG_DIR", r"D:\Injected\Logs"),
    ]);

    assert!(matches!(
        resolve(true, &environment).unwrap_err(),
        PathsError::MissingEnvironmentVariable("USERPROFILE")
    ));
}

#[test]
fn missing_overrides_fall_back_to_windows_environment_paths() {
    let environment = env(&[
        ("APPDATA", r"C:\Users\Test\AppData\Roaming"),
        ("LOCALAPPDATA", r"C:\Users\Test\AppData\Local"),
        ("USERPROFILE", r"C:\Users\Test"),
    ]);

    let paths = resolve(true, &environment).unwrap();

    assert_eq!(
        paths.config_dir,
        Path::new(r"C:\Users\Test\AppData\Roaming\GoForBuddy")
    );
    assert_eq!(
        paths.log_dir,
        Path::new(r"C:\Users\Test\AppData\Local\GoForBuddy\logs")
    );
}

#[test]
fn workbuddy_path_ignores_data_overrides_and_uses_userprofile() {
    let environment = env(&[
        ("APPDATA", r"C:\Users\Test\AppData\Roaming"),
        ("LOCALAPPDATA", r"C:\Users\Test\AppData\Local"),
        ("USERPROFILE", r"C:\Users\Test"),
        ("GOFORBUDDY_DATA_DIR", r"D:\Injected\Data"),
    ]);

    let paths = resolve(true, &environment).unwrap();

    assert_eq!(
        paths.workbuddy_models_path,
        Path::new(r"C:\Users\Test\.workbuddy\models.json")
    );
}

#[test]
fn non_windows_paths_are_home_based_macos_paths() {
    let environment = env(&[("HOME", "/Users/test")]);

    let paths = resolve(false, &environment).unwrap();

    assert_eq!(
        paths.config_dir,
        Path::new("/Users/test/Library/Application Support/GoForBuddy")
    );
    assert_eq!(
        paths.log_dir,
        Path::new("/Users/test/Library/Logs/GoForBuddy")
    );
    assert_eq!(
        paths.workbuddy_models_path,
        Path::new("/Users/test/.workbuddy/models.json")
    );
    assert_eq!(
        paths.settings_path(),
        Path::new("/Users/test/Library/Application Support/GoForBuddy/settings.json")
    );
}

#[test]
fn missing_required_environment_variables_are_reported() {
    let empty = BTreeMap::new();

    assert!(matches!(
        resolve(true, &empty).unwrap_err(),
        PathsError::MissingEnvironmentVariable("APPDATA")
    ));
    assert!(matches!(
        resolve(false, &empty).unwrap_err(),
        PathsError::MissingEnvironmentVariable("HOME")
    ));
}

#[test]
fn blank_required_environment_values_are_treated_as_missing() {
    let blank_home = env(&[("HOME", "")]);
    assert!(matches!(
        resolve(false, &blank_home).unwrap_err(),
        PathsError::MissingEnvironmentVariable("HOME")
    ));

    let whitespace_windows = env(&[
        ("APPDATA", "   "),
        ("LOCALAPPDATA", r"C:\Users\Test\AppData\Local"),
        ("USERPROFILE", r"C:\Users\Test"),
    ]);
    assert!(matches!(
        resolve(true, &whitespace_windows).unwrap_err(),
        PathsError::MissingEnvironmentVariable("APPDATA")
    ));
}

#[test]
fn blank_overrides_are_ignored_and_platform_paths_are_used() {
    let environment = env(&[
        ("HOME", "/Users/test"),
        ("APPDATA", r"C:\Users\Test\AppData\Roaming"),
        ("LOCALAPPDATA", r"C:\Users\Test\AppData\Local"),
        ("USERPROFILE", r"C:\Users\Test"),
        ("GOFORBUDDY_DATA_DIR", "  "),
        ("GOFORBUDDY_LOG_DIR", ""),
    ]);

    let macos_paths = resolve(false, &environment).unwrap();
    assert_eq!(
        macos_paths.config_dir,
        Path::new("/Users/test/Library/Application Support/GoForBuddy")
    );
    assert_eq!(
        macos_paths.log_dir,
        Path::new("/Users/test/Library/Logs/GoForBuddy")
    );

    let windows_paths = resolve(true, &environment).unwrap();
    assert_eq!(
        windows_paths.config_dir,
        Path::new(r"C:\Users\Test\AppData\Roaming\GoForBuddy")
    );
    assert_eq!(
        windows_paths.log_dir,
        Path::new(r"C:\Users\Test\AppData\Local\GoForBuddy\logs")
    );
}
