use chrono::{TimeZone, Utc};
use goforbuddy_core::usage::parse_usage;

#[test]
fn parses_all_three_windows_and_formats_percent() {
    let payload = r#"{
      "usage": {
        "rolling": {"status": "active", "percent": 62.4, "resetsAt": "2026-12-10T12:00:00Z"},
        "weekly": {"status": "active", "percent": 31, "resetsAt": 1796990400},
        "monthly": {"status": "active", "percent": 44.6, "resetsAt": 1796990400000}
      }
    }"#;
    let now = Utc.timestamp_opt(0, 0).unwrap();
    let snapshot = parse_usage(payload.as_bytes(), now).expect("usage must parse");

    assert_eq!(snapshot.rolling.percent_text(), "62%");
    assert_eq!(snapshot.weekly.percent_text(), "31%");
    assert_eq!(snapshot.monthly.percent_text(), "45%");
    assert!(snapshot.rolling.resets_at.is_some());
    assert!(snapshot.weekly.resets_at.is_some());
    assert_eq!(snapshot.monthly.resets_at, snapshot.weekly.resets_at);
}

#[test]
fn missing_windows_do_not_produce_a_fake_snapshot() {
    let payload = r#"{"usage":{"rolling":{"percent":10}}}"#;
    assert!(parse_usage(payload.as_bytes(), Utc::now()).is_none());
}

#[test]
fn percent_is_clamped_to_zero_and_one_hundred() {
    let payload = r#"{
      "usage": {
        "rolling": {"percent": -5},
        "weekly": {"percent": 150},
        "monthly": {"percent": 44}
      }
    }"#;
    let snapshot = parse_usage(payload.as_bytes(), Utc::now()).expect("usage must parse");
    assert_eq!(snapshot.rolling.percent_text(), "0%");
    assert_eq!(snapshot.weekly.percent_text(), "100%");
    assert_eq!(snapshot.monthly.percent_text(), "44%");
}
