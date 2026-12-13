# Go for Buddy

**简体中文** | [English](README_EN.md)

<p align="center">
  <strong>把 OpenCode Go 一键接入 WorkBuddy 的轻量级本地代理。</strong><br>
  A lightweight local proxy that connects OpenCode Go to WorkBuddy.
</p>

<p align="center">
  <img alt="macOS 13+" src="https://img.shields.io/badge/macOS-13%2B-black?logo=apple">
  <img alt="Swift" src="https://img.shields.io/badge/Swift-6-orange?logo=swift">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-workspace-000000?logo=rust">
  <a href="https://github.com/westzhao13/go-for-buddy/actions/workflows/rust-windows.yml"><img alt="Rust Windows" src="https://github.com/westzhao13/go-for-buddy/actions/workflows/rust-windows.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="MIT License" src="https://img.shields.io/github/license/westzhao13/go-for-buddy"></a>
</p>

Go for Buddy 是一个 macOS 菜单栏应用。它在本机启动一个兼容 OpenAI API 的轻量代理，把 OpenCode Go 的模型接入 WorkBuddy，并统一处理上游地址、鉴权、User-Agent、会话头、模型发现、探活和套餐用量显示。

## 功能亮点

- 一键接入：填写 OpenCode Go API Key，启动代理后自动配置 WorkBuddy 自定义模型。
- 模型同步：自动拉取最新模型列表，并并发探活可用模型。
- 用量展示：在菜单栏查看 OpenCode Go 的 5 小时、每周和每月套餐用量。
- 安全写入：写入前备份、原子替换、读回校验，并保留其他供应商配置。
- 本地凭据：真实 API Key 只保存在本机凭据文件，不写入 WorkBuddy 配置。
- 配置可逆：支持手动写入、启动后自动写入，以及移除 Go for Buddy 管理的模型。
- 一键升级：自动或手动检查 GitHub Releases 新版本，校验 SHA-256 与平台签名后原地替换并重启，保留 API Key、配置和缓存。

## 界面

| Workbuddy菜单栏 | Workbuddy配置 |
|---|---|
| <img width="344" alt="Go for Buddy 菜单" src="https://github.com/user-attachments/assets/7fca435d-0d1a-407d-9800-22aca851b982"> | <img width="882" alt="Go for Buddy 配置窗口" src="https://github.com/user-attachments/assets/abbac1fc-f613-4342-a6f1-051848a67848"> |

| MacOS Bar | Windows Bar |
|---|---|
| <img width="409" alt="Go for Buddy Bar 菜单" src="https://github.com/user-attachments/assets/3b929e73-16ae-4c3e-b67f-834c8c2b0486"> | <img width="409" alt="WorkBuddy 配置" src="https://github.com/user-attachments/assets/c143ed47-6f0e-471d-9aa7-1b780a397e37"> |

## 快速开始

### 环境要求

- macOS 13 或更高版本
- 已安装 WorkBuddy
- OpenCode Go API Key

### 安装

**macOS**：

1. 从 [Releases](https://github.com/westzhao13/go-for-buddy/releases) 下载最新 `.dmg`。
2. 打开 DMG，把 `GoForBuddy.app` 拖入 `Applications`。
3. 启动 Go for Buddy，在菜单中打开「配置 API…」。
4. 填写 OpenCode Go API Key，保存并启动代理。
5. 代理启动后会自动写入 WorkBuddy 配置。

如果 macOS 没有显示「仍要打开」，先确认 `GoForBuddy.app` 已经拖入 `Applications`，再执行：

```bash
sudo xattr -dr com.apple.quarantine "/Applications/GoForBuddy.app"
open "/Applications/GoForBuddy.app"
```

**Windows（便携版 zip）**：

1. 从 [Releases](https://github.com/westzhao13/go-for-buddy/releases) 或 `Rust Windows` CI Artifact 下载 `GoForBuddy-windows-x64-portable.zip` 并解压。
2. 直接运行 `GoForBuddy.exe`（同目录带 `GoForBuddy.portable` 时数据与日志存放在解压目录；删除该文件则使用 `%APPDATA%\GoForBuddy` 与 `%LOCALAPPDATA%\GoForBuddy\logs`；API Key 保存在 Windows 凭据管理器中）。
3. 首次运行可能触发 **Windows Defender SmartScreen** 未签名提醒，点击「更多信息」→「仍要运行」即可。

### 从源码构建

**macOS**（需要 Command Line Tools，不依赖 Xcode 工程）：

```bash
git clone https://github.com/westzhao13/go-for-buddy.git
cd go-for-buddy
scripts/build.sh
open build/GoForBuddy.app
```

**Windows**（需要 Rust `stable-x86_64-pc-windows-msvc` 与 Visual Studio Build Tools C++ 工作负载）：

```powershell
.\scripts\build-windows.ps1 -Test -Package
```

## 工作方式

```mermaid
flowchart LR
    WB[WorkBuddy] -->|OpenAI-compatible request| P[Go for Buddy local proxy]
    P -->|auth, session header, user agent| OG[OpenCode Go]
    P --> M[Model discovery and probing]
    P --> U[Plan usage API]
    P <--> C[~/.workbuddy/models.json]
```

WorkBuddy 使用 `http://127.0.0.1:8787/v1/chat/completions`，本地代理使用的客户端 Key 固定为 `bridge`。真实的 OpenCode Go API Key 只由 Go for Buddy 保存在本机。

## 菜单功能

| 菜单项 | 作用 |
|---|---|
| 用量 | 显示 OpenCode Go 的 5 小时、每周、每月用量百分比 |
| 代理状态 | 显示是否在线、本地端口、PID 和上次检测时间 |
| 启动代理 / 停止代理 | 控制 app 进程内的代理；端口被无关进程占用时不会强杀 |
| 配置 API… | 配置 OpenCode Go API Key |
| 拉取并测试模型 | 经本地代理拉取模型清单并并发探活 |
| 写入 WorkBuddy 配置… | 只写入本次可用模型；无可用模型时不改动现有文件 |
| 供应商 | 切换当前可用供应商 |
| 打开模型配置… | 打开 `~/.workbuddy/models.json` |
| 打开日志目录 | 打开 `~/Library/Logs/GoForBuddy/` |
| 检查更新… | 检查 GitHub Releases 最新正式版；发现新版本时变为「立即升级到 vX.Y.Z…」，确认后下载校验并自动重启 |

## 隐私与凭据

- API Key 保存在 `~/Library/Application Support/GoForBuddy/credentials.json`，文件权限为 `0600`。
- API Key 不会写入 `providers.json`，也不会写入 `~/.workbuddy/models.json`。
- WorkBuddy 收到的 Key 是固定的 `bridge`，不是真实 API Key。
- 日志会对 Key、Authorization、JWT、邮箱、workspace/session ID 和查询参数进行脱敏。
- WorkBuddy 配置写入前会备份，并只保留最近 5 份备份。

> 请勿提交 `credentials.json`、`.env` 或包含真实 Key 的日志。

## 配置路径

| 内容 | 路径 |
|---|---|
| 供应商配置 | `~/Library/Application Support/GoForBuddy/providers.json` |
| API Key | `~/Library/Application Support/GoForBuddy/credentials.json` |
| 探活缓存 | `~/Library/Application Support/GoForBuddy/probe-cache.json` |
| 应用日志 | `~/Library/Logs/GoForBuddy/goforbuddy.log` |
| 代理日志 | `~/Library/Logs/GoForBuddy/bridge.log` |
| 更新日志 | `~/Library/Logs/GoForBuddy/updater.log` |
| WorkBuddy 配置 | `~/.workbuddy/models.json` |

## 开发

Swift 应用：

```bash
scripts/build.sh
scripts/test.sh
```

Rust workspace：

```bash
cd rust
cargo test --workspace --locked
cargo fmt -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
```

生成本地测试 DMG（ad-hoc 签名，不用于对外分发）：

```bash
scripts/package-macos.sh
```

正式发布必须使用 Developer ID 签名并完成 Apple 公证。`--release` 会在缺少凭据时失败，并在完成后验证签名、公证票据和 Gatekeeper：

```bash
CODESIGN_IDENTITY="Developer ID Application: Your Name (TEAMID)" \
NOTARY_PROFILE="notarytool-profile" \
scripts/package-macos.sh --release
```

GitHub Release 工作流需要配置这些 secrets：`MACOS_CERTIFICATE_P12`、`MACOS_CERTIFICATE_PASSWORD`、`APPLE_ID`、`APPLE_TEAM_ID`、`APPLE_APP_PASSWORD`。其中证书 secret 必须是 `.p12` 文件的单行规范 Base64。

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

完整的配置、写入规则、端口处理和常见问题见 [docs/USAGE.md](docs/USAGE.md)。

## 文档

- [使用说明](docs/USAGE.md)
- [Rust workspace](rust/README.md)
- [Windows CI](.github/workflows/rust-windows.yml)

## License

[MIT](LICENSE) © 2026 XiangZhao
