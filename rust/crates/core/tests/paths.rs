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
