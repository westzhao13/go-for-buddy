use std::fs;

use goforbuddy_core::session::session_id_for_body;
use serde_json::Value;

#[derive(serde::Deserialize)]
struct FixtureFile {
    cases: Vec<Fixture>,
}

#[derive(serde::Deserialize)]
struct Fixture {
    id: String,
    payload: Value,
    expected_session: String,
}

#[test]
fn golden_session_fixtures_are_byte_identical() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../tests/contracts/session_fixtures.json"
    );
    let raw = fs::read_to_string(path).expect("fixtures file must be readable");
    let fixtures: FixtureFile = serde_json::from_str(&raw).expect("fixtures must be valid JSON");

    assert_eq!(fixtures.cases.len(), 10, "fixture count must stay locked");

    for case in &fixtures.cases {
        let body = serde_json::to_vec(&case.payload).expect("payload must serialize");
        let actual = session_id_for_body(&body);
        assert_eq!(
            actual, case.expected_session,
            "session mismatch for fixture {}",
            case.id
        );
    }
}
