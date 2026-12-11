use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use goforbuddy_core::session::session_id_for_body;
use serde_json::Value;

const SESSION_FIXTURE_RELATIVE_PATH: &str = "tests/contracts/session_fixtures.json";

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

fn session_fixture_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("core crate must be nested three levels below the repository root")
        .join(SESSION_FIXTURE_RELATIVE_PATH)
}

fn fixture_read_error(path: &Path, error: &io::Error) -> String {
    format!(
        "failed to read session fixtures at {}: {error}. Run the Rust tests from the full \
         repository checkout whose root contains {}. Copying only rust/ is unsupported.",
        path.display(),
        SESSION_FIXTURE_RELATIVE_PATH
    )
}

#[test]
fn fixture_read_error_names_resolved_path_and_repository_root_requirement() {
    let path = session_fixture_path();
    assert!(
        path.is_absolute(),
        "fixture path must be resolved from the repository checkout: {}",
        path.display()
    );
    assert!(
        !path
            .components()
            .any(|component| component == Component::ParentDir),
        "fixture path must not contain parent traversal: {}",
        path.display()
    );

    let message = fixture_read_error(&path, &io::Error::from(io::ErrorKind::NotFound));
    let resolved_path = path.display().to_string();

    assert!(message.contains(&resolved_path), "missing path: {message}");
    assert!(
        message.contains(
            "repository checkout whose root contains tests/contracts/session_fixtures.json"
        ),
        "missing repository-root instruction: {message}"
    );
}

#[test]
fn golden_session_fixtures_are_byte_identical() {
    let path = session_fixture_path();
    let raw = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{}", fixture_read_error(&path, &error)));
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
