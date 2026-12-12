#!/bin/bash
# Import a Developer ID Application certificate into an ephemeral CI keychain.
set -euo pipefail

missing=()
[[ -n "${MACOS_CERTIFICATE_P12:-}" ]] || missing+=("MACOS_CERTIFICATE_P12")
[[ -n "${MACOS_CERTIFICATE_PASSWORD:-}" ]] || missing+=("MACOS_CERTIFICATE_PASSWORD")
if [[ ${#missing[@]} -gt 0 ]]; then
    printf 'Missing required environment variables: %s\n' "$(IFS=', '; echo "${missing[*]}")" >&2
    exit 1
fi

WORK_DIR="${RUNNER_TEMP:-$(mktemp -d /tmp/goforbuddy-signing.XXXXXX)}"
mkdir -p "$WORK_DIR"
KEYCHAIN_PATH="$WORK_DIR/app-signing.keychain-db"
CERTIFICATE_PATH="$WORK_DIR/developer-id.p12"
KEYCHAIN_PASSWORD="$(uuidgen)-$(uuidgen)"
KEYCHAIN_CREATED=false

cleanup() {
    local status=$?
    trap - EXIT
    if [[ -e "$CERTIFICATE_PATH" ]]; then
        unlink "$CERTIFICATE_PATH"
    fi
    if [[ "$status" -ne 0 && "$KEYCHAIN_CREATED" == true && -e "$KEYCHAIN_PATH" ]]; then
        security delete-keychain "$KEYCHAIN_PATH" >/dev/null 2>&1 || true
    fi
    exit "$status"
}
trap cleanup EXIT

normalized_certificate="$(printf '%s' "$MACOS_CERTIFICATE_P12" | tr -d '[:space:]')"
if [[ -z "$normalized_certificate" ]]; then
    echo "MACOS_CERTIFICATE_P12 is empty after removing whitespace" >&2
    exit 1
fi

printf '%s' "$normalized_certificate" | base64 -D > "$CERTIFICATE_PATH"
chmod 600 "$CERTIFICATE_PATH"
if [[ ! -s "$CERTIFICATE_PATH" ]]; then
    echo "MACOS_CERTIFICATE_P12 did not decode to a certificate file" >&2
    exit 1
fi

reencoded_certificate="$(base64 < "$CERTIFICATE_PATH" | tr -d '[:space:]')"
if [[ "$normalized_certificate" != "$reencoded_certificate" ]]; then
    echo "MACOS_CERTIFICATE_P12 is not valid Base64; export the .p12 file again and encode it as one canonical Base64 value" >&2
    exit 1
fi

security create-keychain -p "$KEYCHAIN_PASSWORD" "$KEYCHAIN_PATH"
KEYCHAIN_CREATED=true
security set-keychain-settings -lut 21600 "$KEYCHAIN_PATH"
security unlock-keychain -p "$KEYCHAIN_PASSWORD" "$KEYCHAIN_PATH"

if ! import_output="$(security import "$CERTIFICATE_PATH" \
    -P "$MACOS_CERTIFICATE_PASSWORD" \
    -A -t cert -f pkcs12 -k "$KEYCHAIN_PATH" 2>&1)"; then
    [[ -z "$import_output" ]] || printf '%s\n' "$import_output" >&2
    echo "Failed to import the Developer ID certificate; verify MACOS_CERTIFICATE_P12 is Base64-encoded PKCS#12 and MACOS_CERTIFICATE_PASSWORD is the export password" >&2
    exit 1
fi

security set-key-partition-list \
    -S apple-tool:,apple:,codesign: \
    -s -k "$KEYCHAIN_PASSWORD" "$KEYCHAIN_PATH" >/dev/null
security list-keychains -d user -s "$KEYCHAIN_PATH"

identity_output="$(security find-identity -v -p codesigning "$KEYCHAIN_PATH")"
identity="$(printf '%s\n' "$identity_output" | sed -n 's/.*"\(Developer ID Application:.*\)"/\1/p' | head -1)"
if [[ -z "$identity" ]]; then
    echo "No Developer ID Application identity found in the imported certificate" >&2
    printf '%s\n' "$identity_output" >&2
    exit 1
fi

if [[ -n "${GITHUB_ENV:-}" ]]; then
    printf 'CODESIGN_IDENTITY=%s\n' "$identity" >> "$GITHUB_ENV"
else
    printf 'CODESIGN_IDENTITY=%s\n' "$identity"
fi

echo "Developer ID certificate imported: $identity"
