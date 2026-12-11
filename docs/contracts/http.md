# HTTP Proxy Contract

This contract locks the behavior the Rust proxy must reproduce. Evidence references point at the shipping Swift implementation.

## Binding

- Listen only on `127.0.0.1:8787`.
- Tests may override the port via `GOFORBUDDY_PORT`.
- Never bind to a public interface.

## Routes

| Method + Path | Handling |
|---|---|
| `GET /` | Local. Returns `{"ok":true,"bridge":"opencode-go"}`, HTTP 200. |
| `GET /health` | Local. Same body as `/`. Never forwarded upstream. |
| `GET /v1/models` | Forward to upstream `{base}/models`, query preserved. |
| `POST /v1/chat/completions` | Forward to upstream `{base}/chat/completions`, query preserved. |
| Anything else | HTTP 404 with `{"error":{"message":"unknown path: <path>","type":"bridge_error"}}`. |

Evidence: `Sources/ProxyServer.swift:322-360`.

Path safety: reject any path containing `..`, `//`, `%2e` (case-insensitive), or the same patterns after percent-decoding.

URL joining: strip the request's `/v1` prefix, then append the remainder to the upstream base path. The preset base already ends in `/v1` (`https://opencode.ai/inference/go/openai/v1`), so `/v1/chat/completions` maps to `.../v1/chat/completions`.

## Request Limits

- Header block: at most 64 KiB. Evidence: `Sources/ProxyServer.swift:19`.
- Body: at most 32 MiB; exceeding it returns 413 `bridge_error`. Evidence: `Sources/ProxyServer.swift:167`.
- A request with `Transfer-Encoding: chunked` returns 411 `bridge_error` and asks for `Content-Length`. Evidence: `Sources/ProxyServer.swift:49`.

## Upstream Headers

| Header | Rule |
|---|---|
| `Authorization` | Always overwritten with `Bearer <real API key>`. Omitted only when the key is empty. |
| `Content-Type` | Fixed `application/json`. |
| `Accept` | Passthrough from the client; defaults to `application/json`. |
| `User-Agent` | Fixed, byte-exact: `opencode-go-bridge/1.0 (WorkBuddy)`. Cloudflare filters generic UAs, so this value must not be "modernized". |
| `x-opencode-session` | POST + preset provider only. Value from the session contract. GET never carries it. |
| All other client headers | Dropped. |

Evidence: `Sources/ProxyServer.swift:452-478`, `Sources/ProviderModels.swift:64`.

## Streaming

- Streaming is decided by the request JSON body: only `"stream": true` (boolean true) enables relay mode. Evidence: `Sources/ProxyServer.swift:481-487`.
- Streaming responses pass through the upstream status and `Content-Type`, then add `Cache-Control: no-cache` and `Connection: close`, and forward bytes incrementally with HTTP chunked framing.
- Non-streaming responses are buffered and returned with `Content-Length`.
- If the upstream fails before any response header was sent, return 502 `bridge_error` with `upstream connect failed: <reason>`.
- Client disconnect cancels the upstream request.
- Timeout: 600 seconds for both request and resource budgets.

## Error Body Shape

Every proxy-generated error uses:

```json
{"error":{"message":"<human message>","type":"bridge_error"}}
```

## Logging

- Rolling file logs; never log `Authorization`, API keys, or full request bodies.
- Session IDs are derived values, not secrets, but the seed bytes contain user content and must not be logged either.
