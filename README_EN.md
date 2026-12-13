# Go for Buddy

**English** | [简体中文](README.md)

<p align="center">
  <strong>A lightweight local proxy that connects OpenCode Go to WorkBuddy.</strong>
</p>

<p align="center">
  <img alt="macOS 13+" src="https://img.shields.io/badge/macOS-13%2B-black?logo=apple">
  <img alt="Swift" src="https://img.shields.io/badge/Swift-6-orange?logo=swift">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-workspace-000000?logo=rust">
  <a href="https://github.com/westzhao13/go-for-buddy/actions/workflows/rust-windows.yml"><img alt="Rust Windows" src="https://github.com/westzhao13/go-for-buddy/actions/workflows/rust-windows.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="MIT License" src="https://img.shields.io/github/license/westzhao13/go-for-buddy"></a>
</p>

Go for Buddy is a macOS menu bar app. It starts a lightweight OpenAI-compatible proxy on your Mac, connects OpenCode Go models to WorkBuddy, and handles upstream URLs, authentication, User-Agent, session headers, model discovery, probing, and plan usage display in one place.

## Highlights

- One-click setup: Enter your OpenCode Go API key; after the proxy starts, WorkBuddy custom models are configured automatically.
- Model sync: Fetch the latest model list automatically and probe available models concurrently.
- Usage at a glance: View 5-hour, weekly, and monthly OpenCode Go plan usage from the menu bar.
- Safe writes: Back up before writing, replace atomically, verify by reading back, and preserve other providers.
- Local credentials: The real API key stays in a local credentials file and is never written to WorkBuddy config.
- Reversible configuration: Supports manual writes, automatic writes after startup, and removal of models managed by Go for Buddy.
- In-app updates: Automatically or manually check GitHub Releases, verify SHA-256 checksums and platform signatures, and replace the app in place while preserving API keys, config, and cache.

## Screenshots

| Menu bar | Configuration |
|---|---|
| <img width="344" alt="Go for Buddy menu" src="https://github.com/user-attachments/assets/7fca435d-0d1a-407d-9800-22aca851b982"> | <img width="882" alt="Go for Buddy configuration window" src="https://github.com/user-attachments/assets/abbac1fc-f613-4342-a6f1-051848a67848"> |

<p align="center">
  <img width="409" alt="Go for Buddy bar menu" src="https://github.com/user-attachments/assets/3b929e73-16ae-4c3e-b67f-834c8c2b0486">
</p>

## Quick Start

### Requirements

- macOS 13 or later
- WorkBuddy installed
- OpenCode Go API key

### Installation

**macOS**:

1. Download the latest `.dmg` from [Releases](https://github.com/westzhao13/go-for-buddy/releases).
2. Open the DMG and drag `GoForBuddy.app` into `Applications`.
3. Launch Go for Buddy and open "Configure API..." from the menu.
4. Enter your OpenCode Go API key, save, and start the proxy.
5. Once the proxy starts, the WorkBuddy configuration is written automatically.

If macOS does not show "Open Anyway", confirm that `GoForBuddy.app` is in `Applications`, then run:

```bash
sudo xattr -dr com.apple.quarantine "/Applications/GoForBuddy.app"
open "/Applications/GoForBuddy.app"
```

**Windows (portable zip)**:

1. Download `GoForBuddy-windows-x64-portable.zip` from [Releases](https://github.com/westzhao13/go-for-buddy/releases) or the `Rust Windows` CI artifact and extract it.
2. Run `GoForBuddy.exe` (keeping `GoForBuddy.portable` beside the binary stores config and logs in the extracted folder; removing it uses `%APPDATA%\GoForBuddy` and `%LOCALAPPDATA%\GoForBuddy\logs`; the API key is stored in Windows Credential Manager).
3. Because the Windows binary is unsigned, **Windows Defender SmartScreen** may prompt on first launch — click "More info" → "Run anyway".

### Build from Source

**macOS** (requires Command Line Tools; no Xcode project needed):

```bash
git clone https://github.com/westzhao13/go-for-buddy.git
cd go-for-buddy
scripts/build.sh
open build/GoForBuddy.app
```

**Windows** (requires Rust `stable-x86_64-pc-windows-msvc` and Visual Studio Build Tools C++ workload):

```powershell
.\scripts\build-windows.ps1 -Test -Package
```

## How It Works

```mermaid
flowchart LR
    WB[WorkBuddy] -->|OpenAI-compatible request| P[Go for Buddy local proxy]
    P -->|auth, session header, user agent| OG[OpenCode Go]
    P --> M[Model discovery and probing]
    P --> U[Plan usage API]
    P <--> C[~/.workbuddy/models.json]
```

WorkBuddy uses `http://127.0.0.1:8787/v1/chat/completions`, and the client key used by the local proxy is fixed to `bridge`. The real OpenCode Go API key is stored only by Go for Buddy on your Mac.

## Menu Features

| Menu item | Description |
|---|---|
| Usage | Shows OpenCode Go 5-hour, weekly, and monthly usage percentages |
| Proxy status | Shows whether the proxy is online, the local port, PID, and last check time |
| Start / Stop Proxy | Controls the proxy inside the app process; unrelated processes on the port are never force-killed |
| Configure API... | Configures the OpenCode Go API key |
| Fetch and Test Models | Fetches the model list through the local proxy and probes models concurrently |
| Write WorkBuddy Config... | Writes only models available in this run; leaves the existing file untouched when none are available |
| Provider | Switches the active provider |
| Open Model Config... | Opens `~/.workbuddy/models.json` |
| Open Logs Folder | Opens `~/Library/Logs/GoForBuddy/` |
| Check for Updates… | Checks GitHub Releases for the latest stable release; changes to "Upgrade to vX.Y.Z…" (`立即升级到 vX.Y.Z…`) when available, then downloads, verifies, and restarts in place after confirmation |

## Privacy and Credentials

- The API key is stored in `~/Library/Application Support/GoForBuddy/credentials.json` with `0600` permissions.
- The API key is never written to `providers.json` or `~/.workbuddy/models.json`.
- The key received by WorkBuddy is the fixed value `bridge`, not the real API key.
- Logs redact keys, Authorization headers, JWTs, emails, workspace/session IDs, and query parameters.
- WorkBuddy configuration is backed up before each write, with the latest 5 backups retained.

> Do not commit `credentials.json`, `.env`, or logs containing real keys.

## Configuration Paths

| Item | Path |
|---|---|
| Provider configuration | `~/Library/Application Support/GoForBuddy/providers.json` |
| API key | `~/Library/Application Support/GoForBuddy/credentials.json` |
| Probe cache | `~/Library/Application Support/GoForBuddy/probe-cache.json` |
| App log | `~/Library/Logs/GoForBuddy/goforbuddy.log` |
| Proxy log | `~/Library/Logs/GoForBuddy/bridge.log` |
| Updater log | `~/Library/Logs/GoForBuddy/updater.log` |
| WorkBuddy configuration | `~/.workbuddy/models.json` |

## Development

Swift app:

```bash
scripts/build.sh
scripts/test.sh
```

Rust workspace:

```bash
cd rust
cargo test --workspace --locked
cargo fmt -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
```

Build a local test DMG (ad-hoc signed; not for distribution):

```bash
scripts/package-macos.sh
```

Public releases require Developer ID signing and Apple notarization. `--release` fails when credentials are missing and verifies the signature, notarization ticket, and Gatekeeper acceptance before finishing:

```bash
CODESIGN_IDENTITY="Developer ID Application: Your Name (TEAMID)" \
NOTARY_PROFILE="notarytool-profile" \
scripts/package-macos.sh --release
```

The GitHub Release workflow requires these secrets: `MACOS_CERTIFICATE_P12`, `MACOS_CERTIFICATE_PASSWORD`, `APPLE_ID`, `APPLE_TEAM_ID`, and `APPLE_APP_PASSWORD`. The certificate secret must be a canonical single-line Base64 encoding of the `.p12` file.

## CLI

```bash
B=build/GoForBuddy.app/Contents/MacOS/GoForBuddy

$B --version
$B --status
$B --health
$B --start
$B --stop
$B --providers
$B --models
$B --probe
$B --write-workbuddy
$B --check-update
$B --serve
```

See [docs/USAGE.md](docs/USAGE.md) for full configuration details, write rules, port handling, and troubleshooting.

## Documentation

- [Usage guide](docs/USAGE.md)
- [Rust workspace](rust/README.md)
- [Windows CI](.github/workflows/rust-windows.yml)

## License

[MIT](LICENSE) © 2026 XiangZhao
