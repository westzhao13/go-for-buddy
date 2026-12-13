# 应用内「立即升级」设计

日期：2026-12-13
状态：待评审（已按 review 修订）

## 意图

用户无需手动去 GitHub Releases 下载安装包：Go for Buddy 自己发现新版本，用户点「立即升级」后自动下载、替换程序并重启。API Key、`providers.json`、探活缓存、日志、`~/.workbuddy/models.json`、开机自启、便携模式标记等一律不动。

## 目标

- 从 GitHub Releases（`westzhao13/go-for-buddy`）检查最新正式版本，与当前版本比较。
- 有新版本时，菜单项变为「立即升级到 vX.Y.Z…」；确认后下载、校验、替换、重启。
- macOS（Swift）和 Windows（Rust winshell）两端都做，核心行为与状态文案一致。
- 提供 `--check-update` CLI，便于脚本和人工验证。

## 非目标

- 不做增量/差分更新，不做后台静默自动安装（安装必须由用户点击确认）。
- 不支持 prerelease/draft 渠道。
- 不处理 ≤ 0.4.2 的旧版本：它们没有这个功能，只能手动升级一次。
- 不改 release 工作流的产物命名（现有命名已足够）。

## 反目标（技术上能跑但算失败）

- 升级过程中任何失败导致旧版本不可用，或用户数据被改动/删除。
- 未校验完整性就执行下载的程序。
- 升级失败但没有给用户明确原因。

## 约束

- 版本源：`GET https://api.github.com/repos/westzhao13/go-for-buddy/releases/latest`（GitHub 只返回最新正式版，自动排除 draft/prerelease）。环境变量 `GOFORBUDDY_UPDATE_API` 可覆盖地址（测试用）。
- 产物命名（来自 `scripts/package-macos.sh` / `scripts/build-windows.ps1`）：
  - macOS：`GoForBuddy-<ver>-<arch>.dmg`，arch 为 `arm64` 或 `x86_64`
  - Windows：`GoForBuddy-<ver>-windows-x64-portable.zip`，内含 `GoForBuddy.exe` 与 `GoForBuddy.portable`
  - 校验：同一 release 内的 `SHA256SUMS.txt`（`sha256sum` 格式）
- 版本号只接受 `MAJOR.MINOR.PATCH`（可带前缀 `v`），带后缀的一律视为无效。
- URL 与重定向安全策略：
  - 默认生产模式（未设置 `GOFORBUDDY_UPDATE_API`）：只允许 `https://`，且主机限定为 `github.com`、`api.github.com` 或 `*.githubusercontent.com`；重定向的每一跳同样校验，禁止 `https → http` 降级。
  - 测试覆盖模式（显式设置了 `GOFORBUDDY_UPDATE_API`）：允许 `https://`（任意主机）以及主机为 `127.0.0.1` / `localhost` 的 `http://`；同样对重定向每一跳校验。

## 方案对比

| 方案 | 做法 | 取舍 |
|---|---|---|
| A. 原地只替换可执行文件 | macOS 替换 `Contents/MacOS/GoForBuddy`；Windows 替换 `GoForBuddy.exe` | Windows 可行；macOS 会破坏 bundle 签名与公证、`Info.plist` 版本不一致，Gatekeeper 会拒绝启动 → **macOS 不可行** |
| B. 替换整个程序单元 + 外部接力重启（**采用**） | macOS 替换整个 `GoForBuddy.app`（由分离的 helper 脚本在旧进程退出后完成）；Windows 利用「运行中的 exe 可改名」直接换 exe，再拉起新进程 | 符合「只换程序、数据不动」；两端都无需额外安装组件 |
| C. 引入 Sparkle / WinSparkle 等框架 | 第三方更新框架 | 需要 appcast、EdDSA 密钥、额外依赖与构建改造，和当前「无 Xcode 工程、单文件 exe」的轻量定位冲突 |

选 B：它是在两端都能保证签名完好、数据不动的最小方案。「直接替换可执行程序」在 macOS 上落地为替换 `.app` 包（程序本身），用户数据所在的 `~/Library/Application Support/GoForBuddy/` 和 `~/Library/Logs/GoForBuddy/` 不在包内，不受影响。

## 已定设计

### 检查

- 触发：启动后 20 秒自动检查一次，之后每 12 小时一次（静默，失败只记日志）；菜单手动点击时检查并给出结果提示。
- 比较顺序：**先比较版本号**，`latest <= current`（含本地开发版高于线上）直接返回「已是最新版本（v{current}）」，不要求当前平台存在资产；只有 `latest > current` 时才查找本机安装包与 `SHA256SUMS.txt`，找不到则报「该版本没有适用于本机的安装包」，不提供升级。

### 菜单状态（两端一致）

| 状态 | 菜单文字 | 可点 |
|---|---|---|
| Idle | `检查更新…` | 是 |
| Checking | `正在检查更新…` | 否 |
| Available | `立即升级到 v{ver}…` | 是 |
| Downloading | `下载更新 {p}%…`（未知大小时 `下载更新…`） | 否 |
| Installing | `正在安装更新…` | 否 |
| 失败后 | 检查失败回到 Idle；安装失败回到 Available（错误进 HUD/通知，不单设状态） | 是 |

菜单项放在底部版本号 `Go for Buddy x.y.z` 上方。点「立即升级」先弹确认框：
- 标题：`升级到 v{ver}？`
- 正文：首段为「升级会重启 Go for Buddy，代理会短暂中断；API Key、配置和缓存保留。」，后接截断到最多 600 字符且最多 12 行的 release notes（超出补 `…`）。
- 按钮：macOS 使用 `NSAlert` 自定义按钮「立即升级」「取消」；Windows 使用原生 `MessageBoxW(MB_YESNO)`（「是」「否」，正文末尾附「点击「是」开始升级。」）。

### 下载与校验

- 下载 `SHA256SUMS.txt`（上限 64 KB）与安装包（上限 100 MB，包括未知 `Content-Length` / chunked 流式计数上限）到临时目录；SHA-256 不匹配或缺失 → 删除临时文件、报错、不动程序。
- 检查超时 15 秒；下载超时 300 秒。GitHub 返回 403/429 → 「GitHub 接口限流，请稍后再试」。
- **安全边界说明**：macOS 正式版同时受 SHA-256、DMG 公证票据（Gatekeeper）、App 代码签名、TeamIdentifier 一致性及 Bundle ID / 版本号核验保护；Windows 版 exe 当前尚未做代码签名，同源 `SHA256SUMS.txt` 保障传输完整性（防下载损坏/截断），发布源真实性依赖 GitHub HTTPS 与仓库安全，后续引入代码签名后可补签验。

### macOS 安装

1. 位置检查：
   - 必须是 `.app` bundle（`pathExtension == "app"`），否则拒绝（防裸二进制运行时误操作父目录）。
   - bundle 路径含 `/AppTranslocation/` 或以 `/Volumes/` 开头 → 拒绝（「请先把 GoForBuddy.app 拖到"应用程序"文件夹再升级」）。
   - bundle 本身或其父目录任一不可写 → 拒绝（「程序所在目录不可写，请手动下载新版本」）。
2. `hdiutil attach -nobrowse -readonly -noautoopen -mountpoint <tmp>/mnt`，`ditto` 出 `GoForBuddy.app` 到临时目录，`hdiutil detach -force`。
3. 签名与身份校验：
   - 核验新 app `Info.plist`：`CFBundleIdentifier == "com.xiang.goforbuddy"` 且 `CFBundleShortVersionString` 等于目标版本。
   - 新 app 必须通过 `codesign --verify --deep --strict`。
   - 若当前 app 有 TeamIdentifier（Developer ID 正式发布版）：在 DMG 上校验 `codesign --verify --strict` 与 `spctl -a -t open --context context:primary-signature`（`package-macos.sh` 将公证票据 staple 在 DMG 上，这样可离线验证、不受弱网影响），并要求新 app 的 TeamIdentifier 与当前 app 一致；当前 app 为 ad-hoc 签名（本地构建）时跳过 DMG Gatekeeper 与 Team ID 比对。
4. 写出 helper 脚本并以独立进程启动，然后调用 `stopServer()` 停止内置代理及托管的外部 `GoForBuddy --serve` 进程并正常退出。脚本（`umask 077`、`trap '' HUP`、退出清理临时目录）：等待旧 PID 退出（≤ 30 秒，超时若仍存活则中止报错）→ `ditto` 到 `<父目录>/.<当前包名>.new` → 旧包改名 `.<当前包名>.old` → 新包改名为正式名（失败则把 `.old` 改回）→ 删除 `.old` 与临时目录 → `open -n` 新 app。日志以 `0600` 权限写 `~/Library/Logs/GoForBuddy/updater.log`。
5. 新 app 启动后照常自动启动代理、自动写入 WorkBuddy 配置。

### Windows 安装

1. 可写检查：在 exe 所在目录创建并删除探测文件，失败 → 拒绝（「程序所在目录不可写，请手动下载新版本」）。
2. 在单个 `spawn_blocking` 任务中完成磁盘与进程切换（不阻塞 `current_thread` Tokio worker，也不被 `shutdown` 在换文件与拉起新进程之间打断）：先尝试清理残留 `.old`/`.new`，再从 zip 中只取根目录的 `GoForBuddy.exe`（带 100 MiB 解压上限），解压为同目录 `GoForBuddy.exe.new`（同卷，保证改名原子）。不覆盖 `GoForBuddy.portable` 或任何其他文件。
3. 换文件：`GoForBuddy.exe` → `GoForBuddy.exe.old`，`GoForBuddy.exe.new` → `GoForBuddy.exe`；第二步失败则把 `.old` 改回。
4. 以 `GoForBuddy.exe --after-update <旧PID>` 启动新进程（失败则回滚第 3 步并报错），清理临时下载目录，向 UI 发送退出事件（UI 通过 `PostMessageW(WM_CLOSE)` 安全退出，不在事件处理循环内直接销毁窗口）。
5. 新进程看到 `--after-update` 先等旧 PID 退出（≤ 15 秒；`OpenProcess` 失败视作已退出），再进入正常 GUI 启动；拿到单实例互斥锁后重试清理残留 `.old`/`.new`（兼容防病毒软件短暂锁文件）。正常启动时也会顺手清理残留。
6. 开机自启注册表项指向同一路径，无需改动。

### 并发

- 同一时间只允许一个检查或安装任务；确认弹窗打开期间防重入，安装进行中忽略重复点击。
- 模型探活或 WorkBuddy 写入进行中（`busy` / `probe_in_flight`）拒绝发起安装，避免写入中途强制退出。

## 留给实现者

- 两端代码的具体拆分、日志措辞（必须经现有脱敏）、HUD 与通知的具体呈现。
- Windows 下 helper 进程创建标志（`CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS`）。
