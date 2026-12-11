# Configuration v2 Contract

The Windows port keeps schema v2 exactly. Introducing v3 would fork the contract between the unchanged Swift app and the new Rust core; no Windows requirement needs new fields.

## Files

| File | Purpose |
|---|---|
| `providers.json` | Provider list, schema v2, no secrets. |
| `active-provider.json` | `{"id":"<provider-id>"}` single-field object. |
| `probe-cache.json` | Model probe cache (success 24h, failure 30min). |

Windows locations: `%APPDATA%\GoForBuddy\`. macOS locations stay `~/Library/Application Support/GoForBuddy/`.

## providers.json

```json
{
  "version": 2,
  "providers": [
    {
      "id": "opencode-go",
      "kind": "preset",
      "name": "OpenCode Go",
      "vendor": "OpenCode Go",
      "upstreamBaseURL": "https://opencode.ai/inference/go/openai/v1",
      "injectSessionHeader": true,
      "userAgent": "opencode-go-bridge/1.0 (WorkBuddy)",
      "clientAPIKey": "bridge",
      "customModels": null
    }
  ]
}
```

Field naming is camelCase: `upstreamBaseURL`, `injectSessionHeader`, `clientAPIKey`, `customModels`, and model `recommendedAPI`.

## Validation Rules

Evidence: `Sources/ProviderValidation.swift`.

- Provider ids match `^[a-z0-9][a-z0-9-]*$` and are unique.
- `name` and `vendor` are non-empty; `clientAPIKey` is non-empty.
- `upstreamBaseURL` has an `http`/`https` scheme and non-empty host.
- A provider upstream may never point at the proxy itself (`127.0.0.1`, `localhost`, or `::1` on the proxy port).
- The preset provider id is exactly `opencode-go`; its upstream, `injectSessionHeader`, and `userAgent` are read-only.
- Custom model ids are non-empty and unique within a provider.

## Failure Semantics

- Corrupt or version-mismatched `providers.json` returns an explicit error. The app never silently falls back to the preset list.
- An `active-provider.json` id that does not exist in the provider list is an explicit error.
- Saving writes atomically and keeps a timestamped `providers.json.bak-*` backup. Evidence: `Sources/ConfigStore.swift:126-152`.
- The backup is redacted before it is written, and loading re-redacts any pre-existing backup. Evidence: `Sources/ConfigStore.swift:217-240`.

## Local File Hygiene

- Every file this app writes (`providers.json`, `active-provider.json`, `probe-cache.json`, backups, `credentials.json`, logs) is created as `0600`; directories it owns are `0700`. Evidence: `Sources/PrivateFile.swift`.
- Writes go through "create a `0600` temp file, then `rename`", so a file is never briefly world-readable.
- Existing files from older versions are tightened on load instead of being rewritten.
- `probe-cache.json` entries are redacted on load and on store; account console links and workspace ids are never persisted.
- Log lines, CLI output, probe reasons, and proxy error payloads pass through `SensitiveData.redact`. Evidence: `Sources/SensitiveData.swift`.
- Directories owned by other apps (`~/.workbuddy`) are never chmod-ed; only the files this app writes there are `0600`.

## Credentials

- Windows uses Windows Credential Manager via `keyring`: service `GoForBuddy`, account `opencode-go`.
- Keys are trimmed; an empty input deletes the stored key.
- Tests use an in-memory backend; no plaintext key file is written on Windows.
- `providers.json` and WorkBuddy output never contain the real key.
- On macOS the key lives only in `~/Library/Application Support/GoForBuddy/credentials.json` (`0600`); it is never passed to child processes except the deprecated Python bridge, which requires `OPENCODE_GO_API_KEY` in its environment.
