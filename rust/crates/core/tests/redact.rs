use goforbuddy_core::redact::{redact, Redactor};

#[test]
fn known_secret_is_redacted_without_a_prefix() {
    let secret = "opaque-live-key-1234567890".to_string();
    let output = redact("upstream rejected opaque-live-key-1234567890", &[secret]);

    assert_eq!(output, "upstream rejected <redacted>");
}

#[test]
fn url_encoded_known_secret_is_redacted() {
    let secret = "opaque/live+key&123456".to_string();
    let output = redact(
        "failed with opaque%2Flive%2Bkey%26123456 for provider",
        &[secret],
    );

    assert_eq!(output, "failed with <redacted> for provider");
}

#[test]
fn short_known_secret_is_ignored_like_swift() {
    let output = redact("value 123456", &["123456".to_string()]);

    assert_eq!(output, "value 123456");
}

#[test]
fn generic_probe_reason_redacts_known_secret_and_workspace_id() {
    let secret = "opaque-live-key-1234567890".to_string();
    let output = redact(
        "failed with opaque-live-key-1234567890 for wrk_TESTWORKSPACE123456",
        &[secret],
    );

    assert_eq!(output, "failed with <redacted> for <workspace>");
    assert!(!output.contains("opaque-live-key-1234567890"));
    assert!(!output.contains("wrk_TESTWORKSPACE123456"));
}

#[test]
fn redactor_debug_output_does_not_expose_known_secrets() {
    let debug = format!("{:?}", Redactor::new(["opaque-live-key-1234567890"]));

    assert!(!debug.contains("opaque-live-key-1234567890"));
    assert!(debug.contains("Redactor"));
}

#[test]
fn common_credential_fields_are_redacted() {
    let input = "\
apiKey=abcdefghijklmnop clientAPIKey: qrstuvwxyz123456
x-api-key: zyxwvutsrqponml Authorization: Basic YWJjOmRlZg==
Cookie: session=abcdefghijklmnop
OPENCODE_GO_API_KEY=opaque-provider-key-123456
";
    let output = redact(input, &[]);

    assert!(!output.contains("abcdefghijklmnop"));
    assert!(!output.contains("qrstuvwxyz123456"));
    assert!(!output.contains("zyxwvutsrqponml"));
    assert!(!output.contains("YWJjOmRlZg=="));
    assert!(!output.contains("opaque-provider-key-123456"));
    assert!(output.contains("apiKey=<redacted>"));
    assert!(output.contains("Authorization: Basic <redacted>"));
    assert!(output.contains("Cookie=<redacted>"));
}

#[test]
fn bearer_and_access_tokens_are_redacted() {
    let output = redact("Bearer abcdefghijklm access_token: nopqrstuvwxyz1234", &[]);

    assert!(output.contains("Bearer <redacted>"));
    assert!(output.contains("access_token=<redacted>"));
    assert!(!output.contains("abcdefghijklm"));
    assert!(!output.contains("nopqrstuvwxyz1234"));
}

#[test]
fn opaque_authorization_schemes_are_redacted() {
    let output = redact(
        "Authorization: Custom opaque-authorization-value-123456",
        &[],
    );

    assert_eq!(output, "Authorization: Custom <redacted>");
    assert!(!output.contains("opaque-authorization-value-123456"));
}

#[test]
fn benign_token_count_is_preserved() {
    assert_eq!(redact("token: 16", &[]), "token: 16");
}

#[test]
fn jwt_is_redacted() {
    let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
    let output = redact(&format!("header={jwt}"), &[]);

    assert_eq!(output, "header=<jwt>");
}

#[test]
fn jwt_ending_in_hyphen_is_redacted() {
    let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQAAAAA-";
    let output = redact(&format!("header={jwt}"), &[]);

    assert_eq!(output, "header=<jwt>");
}

#[test]
fn email_is_redacted() {
    assert_eq!(
        redact("contact user.name@example.com now", &[]),
        "contact <email> now"
    );
}

#[test]
fn workspace_and_session_ids_are_redacted() {
    let output = redact("wrk_TESTWORKSPACE123456 and ses_DEADBEEF12345678", &[]);

    assert_eq!(output, "<workspace> and <session>");
}

#[test]
fn sk_key_is_redacted() {
    let output = redact("key sk-abcdefgh12345678", &[]);

    assert_eq!(output, "key sk-<redacted>");
}
