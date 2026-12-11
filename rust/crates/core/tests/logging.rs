use std::fs;

use goforbuddy_core::logging::{LogFile, DEFAULT_MAX_BYTES};

#[test]
fn default_max_bytes_matches_swift_log_limit() {
    assert_eq!(DEFAULT_MAX_BYTES, 5 * 1024 * 1024);
}

#[test]
fn write_line_appends_a_redacted_line() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("goforbuddy.log");
    let mut log = LogFile::with_max_bytes(&path, 1024);

    log.write_line(
        "upstream rejected opaque-live-key",
        &["opaque-live-key".to_string()],
    )
    .unwrap();

    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "upstream rejected <redacted>\n"
    );
}

#[test]
fn new_appends_with_the_default_limit() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("goforbuddy.log");
    let mut log = LogFile::new(&path);

    log.write_line("first default log line", &[]).unwrap();

    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "first default log line\n"
    );
}

#[test]
fn write_line_rotates_before_max_bytes_is_exceeded() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("goforbuddy.log");
    let mut log = LogFile::with_max_bytes(&path, 24);

    log.write_line("first line", &[]).unwrap();
    log.write_line("known-secret-123456", &["known-secret-123456".to_string()])
        .unwrap();
    log.write_line("third line", &[]).unwrap();

    let rotated = fs::read_to_string(path.with_extension("log.1")).unwrap();
    let current = fs::read_to_string(&path).unwrap();
    assert_eq!(rotated, "first line\n<redacted>\n");
    assert_eq!(current, "third line\n");
    assert!(!rotated.contains("known-secret-123456"));
}

#[test]
fn rotation_replaces_an_existing_backup() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("goforbuddy.log");
    let backup = path.with_extension("log.1");
    fs::write(&path, "old current\n").unwrap();
    fs::write(&backup, "old backup").unwrap();
    let mut log = LogFile::with_max_bytes(&path, 24);

    log.write_line("a reasonably long line", &[]).unwrap();

    assert_eq!(fs::read_to_string(backup).unwrap(), "old current\n");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "a reasonably long line\n"
    );
}
