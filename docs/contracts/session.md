# Session Derivation Contract

`x-opencode-session` is a stable conversation key derived from the request body. OpenCode Go uses it for routing and prompt-cache affinity, so the derivation must be byte-identical across the Python bridge, the Swift proxy, and the Rust core.

## Canonical Sources

- `~/.local/share/opencode-go-bridge/bridge.py`, `session_id_from(body)` (original reference)
- `Sources/PyJSON.swift:77` (shipping Swift implementation)
- `tests/contracts/session_fixtures.json` (golden fixtures; the acceptance gate)
- `tests/parity/` (Python vs Swift harness that produced the fixtures)

## Algorithm

Given the raw request body bytes:

1. Try to parse the body as a JSON object.
2. If parsing succeeds:
   - `messages` = the `messages` field when it is a non-null array; otherwise an empty array. Only the first two entries are used.
   - `seed` = `python_json_dump(messages[0..2]) + python_str(model)`, where `model` is the top-level `model` field (`"None"` when missing or null).
3. If parsing fails:
   - `seed` = the first 2000 bytes of the body decoded as UTF-8, dropping invalid bytes (Python `decode("utf-8", "ignore")` semantics).
4. `session` = `"ses_" + sha256(seed_utf8).hexdigest()[0..24]` (lowercase hex, 24 characters).

## `python_json_dump` Rules

The seed uses Python-compatible JSON with these settings:

- `sort_keys=true`: object keys sorted by UTF-8 byte order.
- Separators: `", "` between items and `": "` after keys (Python `json.dumps` defaults).
- `ensure_ascii=false`: Unicode characters stay literal.
- String escapes: `\"`, `\\`, `\b`, `\t`, `\n`, `\f`, `\r`; other code points below `0x20` become `\u00xx` (lowercase hex).
- Integers: decimal, no exponent.
- Floats: shortest round-trip form, integral floats keep a `.0` fraction (Python `repr` behavior).
- Booleans: `true` / `false`. Null: `null`.

## `python_str` Rules

Used only for the `model` suffix:

- Missing or null: `"None"`
- String: the string itself
- Boolean: `"True"` / `"False"`
- Integer: decimal form
- Float: Python `repr` form (integral floats keep `.0`)
- Anything else: `"None"`

## Recorded Edge Decisions

These pathological inputs are outside the golden fixture set and are recorded rather than silently ignored:

- **Non-array `messages`**: the Swift app treats it as an empty array; the Python bridge falls back to the raw-body seed for un-sliceable values. The Rust core follows the Swift app so both shipped products behave identically; all realistic WorkBuddy bodies are covered by the fixtures either way.
- **Invalid UTF-8 in the raw fallback**: the Rust core follows the Python bridge and drops invalid bytes. Swift replaces them with U+FFFD. This only affects non-JSON bodies containing invalid UTF-8.

## Acceptance

All cases in `tests/contracts/session_fixtures.json` must produce the exact `expected_session`. The `expected_seed_base64` value is debug data: it is the base64 of the seed string and must never enter the session header or logs.
