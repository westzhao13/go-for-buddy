#!/bin/bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SCRIPT="$ROOT/scripts/import-macos-signing-certificate.sh"
FIXTURES="$ROOT/tests/scripts/fixtures"
TMP="$(mktemp -d /tmp/goforbuddy-signing-test.XXXXXX)"
trap 'find "$TMP" -depth -delete' EXIT

fail() {
    echo "FAIL: $1" >&2
    exit 1
}

assert_contains() {
    local output="$1"
    local expected="$2"
    [[ "$output" == *"$expected"* ]] || fail "expected output to contain: $expected"
}

run_script() {
    local case_dir="$1"
    shift
    mkdir -p "$case_dir"
    env \
        PATH="$FIXTURES:$PATH" \
        RUNNER_TEMP="$case_dir" \
        SECURITY_LOG="$case_dir/security.log" \
        GITHUB_ENV="$case_dir/github-env" \
        "$@" \
        "$SCRIPT"
}

test_missing_credentials_fail_before_using_security() {
    local case_dir="$TMP/missing"
    local output status
    mkdir -p "$case_dir"
    set +e
    output="$(env -u MACOS_CERTIFICATE_P12 -u MACOS_CERTIFICATE_PASSWORD \
        PATH="$FIXTURES:$PATH" RUNNER_TEMP="$case_dir" \
        SECURITY_LOG="$case_dir/security.log" "$SCRIPT" 2>&1)"
    status=$?
    set -e

    [[ "$status" -ne 0 ]] || fail "missing credentials must fail"
    assert_contains "$output" "Missing required environment variables"
    assert_contains "$output" "MACOS_CERTIFICATE_P12"
    assert_contains "$output" "MACOS_CERTIFICATE_PASSWORD"
    [[ ! -e "$case_dir/security.log" ]] || fail "missing credentials must not invoke security"
}

test_invalid_base64_fails_before_using_security() {
    local case_dir="$TMP/invalid-base64"
    local output status
    mkdir -p "$case_dir"
    set +e
    output="$(run_script "$case_dir" \
        MACOS_CERTIFICATE_P12="not-base64!" \
        MACOS_CERTIFICATE_PASSWORD="test-password" 2>&1)"
    status=$?
    set -e

    [[ "$status" -ne 0 ]] || fail "invalid Base64 must fail"
    assert_contains "$output" "MACOS_CERTIFICATE_P12 is not valid Base64"
    [[ ! -e "$case_dir/security.log" ]] || fail "invalid Base64 must not invoke security"
}

test_import_failure_removes_temporary_material() {
    local case_dir="$TMP/import-failure"
    local encoded output status
    encoded="$(printf '%s' 'fake-pkcs12' | base64 | tr -d '[:space:]')"
    set +e
    output="$(run_script "$case_dir" \
        MACOS_CERTIFICATE_P12="$encoded" \
        MACOS_CERTIFICATE_PASSWORD="test-password" \
        FAKE_SECURITY_IMPORT_EXIT=1 2>&1)"
    status=$?
    set -e

    [[ "$status" -ne 0 ]] || fail "certificate import failure must fail"
    assert_contains "$output" "Failed to import the Developer ID certificate"
    [[ ! -e "$case_dir/developer-id.p12" ]] || fail "decoded certificate must be removed"
    grep -q '^delete-keychain ' "$case_dir/security.log" || fail "failed import must remove the keychain"
}

test_missing_identity_fails_clearly() {
    local case_dir="$TMP/missing-identity"
    local encoded output status
    encoded="$(printf '%s' 'fake-pkcs12' | base64 | tr -d '[:space:]')"
    set +e
    output="$(run_script "$case_dir" \
        MACOS_CERTIFICATE_P12="$encoded" \
        MACOS_CERTIFICATE_PASSWORD="test-password" \
        FAKE_SECURITY_NO_IDENTITY=1 2>&1)"
    status=$?
    set -e

    [[ "$status" -ne 0 ]] || fail "missing Developer ID identity must fail"
    assert_contains "$output" "No Developer ID Application identity found"
    grep -q '^delete-keychain ' "$case_dir/security.log" || fail "missing identity must remove the keychain"
}

test_valid_certificate_exports_identity_without_keychain_password_secret() {
    local case_dir="$TMP/valid"
    local encoded output
    encoded="$(printf '%s' 'fake-pkcs12' | base64 | tr -d '[:space:]')"
    output="$(run_script "$case_dir" \
        MACOS_CERTIFICATE_P12="$encoded" \
        MACOS_CERTIFICATE_PASSWORD="test-password" 2>&1)"

    assert_contains "$output" "Developer ID certificate imported"
    grep -Fxq 'CODESIGN_IDENTITY=Developer ID Application: Test Developer (TEAM123)' \
        "$case_dir/github-env" || fail "identity was not exported to GITHUB_ENV"
    [[ ! -e "$case_dir/developer-id.p12" ]] || fail "decoded certificate must be removed"
    [[ "$output" != *"test-password"* ]] || fail "certificate password must not be logged"
    [[ "$output" != *"$encoded"* ]] || fail "certificate data must not be logged"
}

test_missing_credentials_fail_before_using_security
test_invalid_base64_fails_before_using_security
test_import_failure_removes_temporary_material
test_missing_identity_fails_clearly
test_valid_certificate_exports_identity_without_keychain_password_secret

echo "macOS signing certificate tests passed"
