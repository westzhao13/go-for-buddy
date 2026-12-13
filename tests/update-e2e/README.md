# Update E2E Local Mock Release Server

`mock_release.py` 是一个仅依赖 Python 3 标准库（`http.server` / `hashlib`）的本地 GitHub Releases 模拟服务，用于在无需真正发布 GitHub Release 的情况下，对 macOS 与 Windows 双端的 `--check-update` CLI 及应用内「立即升级」进行端到端演练。

## 启动参数

```bash
python3 tests/update-e2e/mock_release.py \
  --dir <assets_dir> \
  --tag v9.9.9 \
  --port 9911
```

| 参数 | 说明 |
| --- | --- |
| `--dir <dir>` | 必填。存放测试发布包（如 `GoForBuddy-9.9.9-arm64.dmg`、`GoForBuddy-9.9.9-windows-x64-portable.zip`）的目录；自动忽略隐藏文件与目录中原有的 `SHA256SUMS.txt` |
| `--tag <tag>` | 必填。`/releases/latest` 返回的 `tag_name`（如 `v9.9.9`） |
| `--port <port>` | 可选。在 `127.0.0.1` 上监听的端口，默认 `9911`（传 `0` 由系统分配随机端口） |
| `--notes <text>` | 可选。自定义 Release 说明文本 |
| `--bad-checksum` | 可选。故意在 `SHA256SUMS.txt` 中返回不匹配的 64 位 SHA-256 哈希，用于验证校验失败保护与临时文件清理 |
| `--redirect-http <url>` | 可选。让资产下载端点（`/assets/<file>`）与 `/releases/redirect` 返回 `302 Found` 并跳转至指定 URL（如 `http://example.com/evil.dmg`），用于验证重定向防 HTTP 降级 / 未授权主机拦截 |

## 提供的端点

- `GET /releases/latest`：返回 GitHub Releases API 形状的正式版 JSON（`draft: false`、`prerelease: false`），所有 `browser_download_url` 指向当前 `127.0.0.1:<port>`。
- `GET /assets/<filename>`：下载 `--dir` 中的对应发布包；启用 `--redirect-http` 时返回 `302` 重定向。
- `GET /assets/SHA256SUMS.txt`：根据 `--dir` 中的发布包动态计算并返回标准 `sha256sum` 格式校验清单；启用 `--bad-checksum` 时故意返回错误哈希。
- `GET /releases/redirect`：仅在启用 `--redirect-http` 时返回 `302` 重定向，便于直接用 `--check-update` CLI 测试重定向拦截。

## macOS 演练步骤

> 注意：在 macOS 上通过 Finder 或 `open` 启动 `.app` 不会继承终端中的环境变量，必须**直接执行 `.app` 包内的可执行文件**以传入 `GOFORBUDDY_UPDATE_API`。

1. 准备高版本测试 DMG（演练结束后记得还原版本号并清理 `dist/`）：
   - 将测试用 `.dmg`（例如 `GoForBuddy-9.9.9-arm64.dmg`）放到 `dist/`。
2. 启动本地 Mock 服务：
   ```bash
   python3 tests/update-e2e/mock_release.py --dir dist --tag v9.9.9 --port 9911
   ```
3. CLI 检查演练：
   ```bash
   GOFORBUDDY_UPDATE_API=http://127.0.0.1:9911/releases/latest \
     build/GoForBuddy.app/Contents/MacOS/GoForBuddy --check-update
   ```
4. GUI 完整升级演练（将待升级的旧版复制到可写目录，如 `~/Applications/GoForBuddy.app`）：
   ```bash
   cp -R build/GoForBuddy.app ~/Applications/GoForBuddy.app
   GOFORBUDDY_UPDATE_API=http://127.0.0.1:9911/releases/latest \
     ~/Applications/GoForBuddy.app/Contents/MacOS/GoForBuddy
   ```
   在菜单栏点击「检查更新…」→ 确认弹窗 → 「立即升级」，验证应用重启为新版本、配置与缓存保留，且 `~/Library/Logs/GoForBuddy/updater.log` 权限为 `0600`。
5. 失败路径演练：
   - 校验失败：使用 `--bad-checksum` 重启 mock 服务，确认报错且旧版不被替换。
   - 重定向降级拦截：使用 `--redirect-http http://example.com/evil.dmg` 重启 mock 服务；GUI 升级时会在下载包阶段拦截，或用 `GOFORBUDDY_UPDATE_API=http://127.0.0.1:9911/releases/redirect` 配合 `--check-update` 验证立即拦截。

## Windows 演练步骤（PowerShell）

1. 打包高版本便携包（例如 `dist\GoForBuddy-9.9.9-windows-x64-portable.zip`）：
   ```powershell
   .\scripts\build-windows.ps1 -Package
   ```
2. 启动本地 Mock 服务：
   ```powershell
   python tests\update-e2e\mock_release.py --dir dist --tag v9.9.9 --port 9911
   ```
3. 在便携测试目录设置环境变量并运行旧版：
   ```powershell
   $env:GOFORBUDDY_UPDATE_API = "http://127.0.0.1:9911/releases/latest"
   .\GoForBuddy.exe --check-update
   .\GoForBuddy.exe
   ```
   在托盘菜单点击「检查更新…」→ 确认弹窗 → 「是」，验证重启为新版本、同目录 `GoForBuddy.portable` 与数据文件不变、无 `.old`/`.new` 残留。
4. 同样可使用 `--bad-checksum` 与 `--redirect-http http://example.com/evil.zip` 验证失败回退与重定向拦截。

## 自动化冒烟测试

```bash
python3 -m unittest -v tests/update-e2e/test_mock_release.py
```
