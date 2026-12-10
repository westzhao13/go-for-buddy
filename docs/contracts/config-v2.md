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
- Saving writes atomically and keeps a timestamped `providers.json.bak-*` backup. Evidence: `Sources/ConfigStore.swift:104-125`.

## Credentials

- Windows uses Windows Credential Manager via `keyring`: service `GoForBuddy`, account `opencode-go`.
- Keys are trimmed; an empty input deletes the stored key.
- Tests use an in-memory backend; no plaintext key file is written on Windows.
- `providers.json` and WorkBuddy output never contain the real key.
