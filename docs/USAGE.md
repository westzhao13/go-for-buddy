# Go for Buddy 使用说明

Go for Buddy 把 OpenCode Go 接到 WorkBuddy。菜单栏负责配置、用量显示、本地代理、模型探活和 WorkBuddy 配置写入。

## 首次使用

1. 打开 `build/GoForBuddy.app`。
2. 点菜单「配置 API…」。
3. 填 OpenCode Go API Key，点「保存并重启代理」。
4. Go for Buddy 会自动启动代理，并把可用模型写入 WorkBuddy 配置。

启动代理前会先检测 WorkBuddy（`/Applications` 或 `~/Applications` 下的 `WorkBuddy.app`，校验 Bundle ID `com.tencent.workbuddy.mac`）。未安装时代理不会启动，点「启动代理」会弹出安装提示。不想自动写入时，在「配置管理 › 启动后自动写入」取消勾选即可。

WorkBuddy 的请求地址会写成 `http://127.0.0.1:8787/v1/chat/completions`，Key 固定写 `bridge`。真实 Key 只在 Go for Buddy 的凭据文件中。

## 配置管理

菜单「配置管理」包含三项：

- **手动写入 WorkBuddy 配置…**：拉取模型、探活、写入 `~/.workbuddy/models.json`。
- **还原（移除 Go 模型）…**：撤销植入——删除 Go for Buddy 写入的条目（按 `providerId` 与旧版 `vendor` 识别），保留其他供应商；动手前先把当前文件安全备份到 `models.json.bak-*`。没有 Go 条目时该项置灰。
- **启动后自动写入**：默认开启。代理启动成功（无论是菜单、CLI 还是自动启动）后自动写入；关闭后只保留手动写入。

还原不做“恢复最近备份”，因为自动写入常态化之后，最新备份往往就是我们自己上一次写入的产物，恢复它等于原地踏步；所以还原的语义是**移除**。自动写入失败（上游不可用、探活全失败、无可用模型）不影响已经运行中的代理，`models.json` 也不会被改动。「拉取并测试模型 ⌘T」仍然只探活、不写文件。

## 配置窗口

当前版本配置窗口只显示 OpenCode Go 套餐。

只需填写 API Key。以下项目由预置配置固定：

- 上游：`https://opencode.ai/inference/go/openai/v1`
- User-Agent：`opencode-go-bridge/1.0 (WorkBuddy)`
- 会话头：自动注入 `x-opencode-session`

### 自定义 API（暂时隐藏）

自定义 API 的底层配置和代理能力仍然保留，但当前版本通过 `AppFeatures.customProvidersEnabled = false` 隐藏：

- 配置窗口不再显示「自定义 API」选项
- 「供应商」子菜单不再显示 custom 配置项
- 已保存的自定义配置和凭据不会删除
- 重新启用时，只需把该 feature flag 改为 `true`

自定义 API 不注入 `x-opencode-session`；该请求头只用于 OpenCode Go 套餐。

保存时会拒绝指向代理自身 `127.0.0.1:8787` 的 Base URL。

「测试连接」会先保存配置并重启代理，再通过本地代理拉取 `/v1/models`。如果供应商只提供显式模型清单且没有模型发现端点，测试可能失败，但探活仍会使用显式清单。

## 供应商配置

配置文件：`~/Library/Application Support/GoForBuddy/providers.json`

```json
{
  "version": 2,
  "providers": [
    {
      "id": "custom-1",
      "kind": "custom",
      "name": "我的供应商",
      "vendor": "我的供应商",
      "upstreamBaseURL": "https://api.example.com/v1",
      "injectSessionHeader": false,
      "userAgent": "GoForBuddy/0.3.1",
      "clientAPIKey": "bridge",
      "customModels": [
        {
          "id": "model-a",
          "name": "模型 A",
          "context": 131072,
          "vision": true,
          "tools": true,
          "recommendedAPI": "chat-completions"
        }
      ]
    }
  ]
}
```

这是对象，不是旧版顶层数组。配置损坏时菜单会显示具体错误，不会静默回退到 OpenCode Go。

## API Key 存储

真实 Key 存储在：

```
~/Library/Application Support/GoForBuddy/credentials.json
```

文件权限必须为 `0600`。该文件不出现在供应商配置窗口中，不会写入 `providers.json` 或 `~/.workbuddy/models.json`。

首次启动时，如果凭据文件没有 OpenCode Go Key，会尝试从 `OPENCODE_GO_API_KEY` 环境变量或 `~/.hermes/.env` 导入一次。导入后以 `credentials.json` 为准。

## 用量显示

菜单顶部为一行横向显示的 OpenCode Go 套餐用量：

```
用量   5 hours xx%   Weekly xx%   Monthly xx%
```

- `5 hours`：5 小时滚动窗口
- `Weekly`：每周窗口
- `Monthly`：每月窗口

数据来自 `https://opencode.ai/zen/go/v1/usage`，只使用当前 OpenCode Go API Key。启动、菜单打开、配置保存后会刷新，并每 5 分钟自动刷新一次。接口不可用时显示 `--`，具体原因放在菜单项 tooltip 中。

## 模型探活

探活通过本地代理执行，因此上游地址、鉴权、User-Agent 和会话头只在一处实现。

- 成功结果缓存 24 小时
- 失败结果缓存 30 分钟
- 缓存键包含供应商 id、上游地址和模型 id
- 缺少 `type` 的模型不会按 chat 模型写入

## WorkBuddy 写入规则

- 同一个 `providerId` 的条目整体替换
- 其他供应商条目保留
- 兼容两种文件形状：`{"models":[...]}` 与 WorkBuddy 规范化后的顶层数组 `[...]`；写入保持文件原有形状
- 写入前备份，原子替换，读回校验
- 只保留最近 5 份备份
- 本次 0 个可用模型时拒绝写入
- 还原 = 移除 Go for Buddy 管理的条目；`models.json.bak-*` 仍保留最近 5 份，可手动用于文件级恢复

## 端口与进程

默认端口是 `8787`，可用环境变量 `GOFORBUDDY_PORT` 覆盖。

启动前会检查端口：

- 端口由 Go for Buddy 占用：允许停止
- 端口由其他程序占用：显示进程命令并拒绝停止
- `--start` 启动 GoForBuddy 自身，不再启动旧 Python 桥
- `--start` / `--start-legacy-bridge` 会先检测 WorkBuddy，未安装时退出码为 1；启动成功后自动写入 WorkBuddy 配置（失败只提示，不影响代理）

旧桥回滚：

```bash
B=build/GoForBuddy.app/Contents/MacOS/GoForBuddy
$B --stop
$B --start-legacy-bridge
```

## 检查更新与升级

Go for Buddy（macOS 菜单栏版与 Windows 系统托盘版）支持在应用内检查 GitHub Releases 最新正式版本并一键升级。升级只替换程序本体，不会改动用户数据与配置。

### 触发时机

- **启动后自动检查**：应用启动 20 秒后静默检查一次。
- **定时检查**：常驻运行期间每 12 小时自动检查一次。后台自动检查遇到网络错误或限流时不弹窗，只写入脱敏后的日志。
- **手动检查**：点击菜单底部版本号上方的「检查更新…」。发现新版本后菜单项会变为「立即升级到 vX.Y.Z…」，点击弹出确认框（说明重启会短暂中断代理、展示截断后的更新日志），确认后才开始下载与替换。
- **CLI 检查**：运行 `--check-update`（macOS 与 Windows 均支持）直接输出是否有可升级版本或已是最新版本，检查失败时返回非零退出码。

版本评估仅接受正式版（自动忽略 GitHub 上的 draft 和 prerelease），并遵循「先比版本、再查安装包」：当前版本等于或高于线上最新版时直接提示「已是最新版本（vX.Y.Z）」。当默认的 `api.github.com` 返回未认证 IP 限流（403/429）时，客户端会自动回退到 GitHub 网页 Release 端点（`github.com/.../releases/latest` 与 `expanded_assets`）继续检查并拉取 `SHA256SUMS.txt`；正在执行模型拉取、探活或写入 WorkBuddy 配置时会拒绝发起安装，避免写入中途退出。

### 安全校验与信任边界

下载前以及每一次 HTTP 3xx 重定向都会校验目标地址：默认仅允许 `https://` 且主机限 `github.com`、`api.github.com`、`*.githubusercontent.com`，禁止降级为 `http://` 或跳转到未授权主机；同时对响应大小施加硬上限（`SHA256SUMS.txt` 64 KB、安装包 100 MB、Windows 解压主程序 100 MB）。

- **macOS**：
  - 下载后必须通过同一次发布中的 `SHA256SUMS.txt` SHA-256 完整性校验。
  - 挂载只读 DMG 提取新应用包后，核验 `CFBundleIdentifier`（`com.xiang.goforbuddy`）、`CFBundleShortVersionString` 与 `codesign --verify --deep --strict`。
  - 对正式签名发布版（当前运行的应用带有 Developer ID `TeamIdentifier`），还会离线校验 DMG 签名与 Apple 公证票据（Gatekeeper `spctl`），并要求新旧版本的 `TeamIdentifier` 一致。从源码本地构建的 ad-hoc 签名版会跳过 Developer ID 与 Gatekeeper 校验，便于本地开发调试。
- **Windows**：
  - 下载后必须通过同一次发布中的 `SHA256SUMS.txt` SHA-256 完整性校验，且仅从 zip 根目录提取 `GoForBuddy.exe`。
  - Windows 可执行文件当前未进行 Authenticode 代码签名：`SHA256SUMS.txt` 用于保障传输完整性（防截断或文件损坏），发布源真实性依赖 GitHub HTTPS 通道与仓库权限安全。

### 数据保留范围

升级过程仅替换应用包（macOS）或主可执行文件（Windows），以下数据全部原样保留：

- 供应商配置 `providers.json`
- API Key：`credentials.json`（macOS）或 Windows 凭据管理器凭据
- 探活缓存 `probe-cache.json`
- `~/.workbuddy/models.json` 及其备份文件
- Windows 便携版标记 `GoForBuddy.portable` 与同目录数据/日志
- Windows 开机自启注册表设置及现有日志目录

### 安装位置限制

应用会在开始下载前检查运行位置，不满足条件时立即提示原因并提供手动下载入口：

- **macOS**：必须从 `.app` 包运行（裸二进制不支持自动替换）；不能位于挂载的 DMG 卷（`/Volumes/`）或系统 App Translocation 隔离目录（请先将 `GoForBuddy.app` 拖入「应用程序」文件夹）；应用包本体及其父目录均需可写。当前发布流水线仅构建 `arm64` DMG，Intel Mac（`x86_64`）在存在新版本时会提示「该版本没有适用于本机的安装包」。
- **Windows**：`GoForBuddy.exe` 所在目录必须可写；若放在无写权限的 `C:\Program Files` 等目录，需手动下载新版本覆盖。

### 失败回滚与更新日志

- 下载中断、超限、SHA-256 校验失败或签名核验失败时，立即删除临时文件并报错，旧版本保持原样继续运行。
- **macOS**：升级前先停止内置代理与托管的外部 `--serve` 子进程，再退出并由分离的升级辅助脚本在同父目录原子切换 `.new` / `.old` 并以原包名重启。若旧进程超时未退出、暂存包缺失或替换失败，脚本会自动中止或回滚到旧版本并清理临时目录。升级日志写入 `~/Library/Logs/GoForBuddy/updater.log`（权限 `0600`）。
- **Windows**：先解压为 `GoForBuddy.exe.new`，在同卷通过 `.old` / `.new` 改名交换并以 `--after-update <旧PID>` 拉起新进程；若拉起新进程失败会自动把 `.old` 回滚为 `GoForBuddy.exe`。新进程启动后会等待旧进程退出并自动重试清理 `.old` / `.new` 残留文件。

### 本地演练与接口覆盖（`GOFORBUDDY_UPDATE_API`）

开发或验收时可通过环境变量 `GOFORBUDDY_UPDATE_API` 覆盖默认的 GitHub Releases API 地址（`https://api.github.com/repos/westzhao13/go-for-buddy/releases/latest`）。设置该变量后，更新客户端允许指向 `http://127.0.0.1` / `http://localhost`（及任意 `https://`），本地回环请求自动绕过系统代理，但仍拒绝非回环 `http://` 与重定向降级。

本地 mock release 服务与 macOS / Windows 端到端演练步骤见 [tests/update-e2e/README.md](../tests/update-e2e/README.md)（在 macOS 上测试时请直接运行 `.app` 包内的可执行文件，以便继承终端环境变量）。

## 命令行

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

## 常见问题

| 现象 | 处理 |
|---|---|
| 菜单提示配置错误 | 查看 `providers.json`，或从同目录 `providers.json.bak-*` 恢复 |
| 端口被占用 | 菜单会显示占用进程；不要停止不认识或无关的进程 |
| OpenCode Go 未配置 Key | 在「配置 API…」填写；旧环境变量只用于首次迁移 |
| 模型全部锁定 | 看 `~/Library/Logs/GoForBuddy/goforbuddy.log` 中的探活原因 |
| 用量显示 `--` | 检查 OpenCode Go API Key；悬停用量行查看具体错误 |
| 写入提示无可用模型 | `~/.workbuddy/models.json` 未被改动，先修复 Key 或网络 |
| 检查更新提示限流 | GitHub API 返回 403/429，稍后再试即可，不影响本地代理使用 |
| 升级提示目录不可写或位置受限 | macOS 请先将 `GoForBuddy.app` 拖入可写的「应用程序」文件夹；Windows 请放到当前用户可写目录或手动下载覆盖 |
| macOS 升级未自动重启或报错 | 查看 `~/Library/Logs/GoForBuddy/updater.log`（权限 `0600`），失败时旧版本会自动保留或回滚 |
