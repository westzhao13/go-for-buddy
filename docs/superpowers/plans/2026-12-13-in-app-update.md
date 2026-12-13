# 应用内「立即升级」Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Go for Buddy 从 GitHub Releases 检查新版本，用户确认后自动下载、校验、替换程序并重启，用户数据不变。

**Architecture:** 两端各自实现、共用一份契约 fixture（`tests/contracts/update_fixtures.json`）锁定版本比较、release 解析、选包、URL 校验与校验和解析的行为。Rust 侧纯逻辑与网络放 `goforbuddy-core`（`update` / `update_client`），Windows 文件替换与 UI 接线放 `winshell`；Swift 侧拆成 `UpdateCheck.swift`（纯逻辑 + 网络）与 `Updater.swift`（macOS 安装），再接入 `AppDelegate` 菜单。

**Tech Stack:** Swift 6 + AppKit + CryptoKit（`swiftc` 直接编译）；Rust 2021 + reqwest + sha2 + tokio + 新增 `zip` crate（仅 winshell）；`hdiutil` / `codesign` / `spctl` / `ditto`。

**Spec:** `docs/superpowers/specs/2026-12-13-in-app-update-design.md`

## Global Constraints

- Release API：`https://api.github.com/repos/westzhao13/go-for-buddy/releases/latest`；覆盖变量 `GOFORBUDDY_UPDATE_API`。
- 请求头：`Accept: application/vnd.github+json`，`User-Agent: GoForBuddy/<当前版本>`。
- 资产名：macOS `GoForBuddy-<ver>-<arch>.dmg`（arch：`arm64` / `x86_64`，取编译期架构）；Windows `GoForBuddy-<ver>-windows-x64-portable.zip`；校验文件 `SHA256SUMS.txt`。
- 版本只接受 `MAJOR.MINOR.PATCH`，可带前缀 `v`。`evaluate` 必须先比版本：仅 `latest > current` 时才查找资产与 `SHA256SUMS.txt`。
- URL 与重定向校验：默认生产模式（`allow_loopback_http == false`）只允许 `https://` 且主机为 `github.com`、`api.github.com` 或 `*.githubusercontent.com`；显式设置 `GOFORBUDDY_UPDATE_API` 时（`allow_loopback_http == true`）允许任意 `https://` 及 `http://127.0.0.1` / `http://localhost`。两端 HTTP 客户端必须对每一次 3xx 重定向重跑该校验（禁止 `https → http` 降级）。
- 上限：`SHA256SUMS.txt` 64 KB，安装包 100 MB（同时覆盖已知 `Content-Length` 与 chunked 未知长度），Windows 解压 exe 上限 100 MB；检查超时 15 秒，下载超时 300 秒。
- 自动检查：启动后 20 秒一次，之后每 12 小时；静默失败只写日志。
- 菜单文案（两端逐字一致）：`检查更新…` / `正在检查更新…` / `立即升级到 v{ver}…` / `下载更新 {p}%…` / `下载更新…` / `正在安装更新…`。
- 确认框：标题 `升级到 v{ver}？`；正文首段 `升级会重启 Go for Buddy，代理会短暂中断；API Key、配置和缓存保留。`；notes 截断到最多 600 字符且最多 12 行（超出补 `…`）；macOS 按钮 `立即升级` / `取消`；Windows 原生 `MessageBoxW(MB_YESNO)` 使用系统 `是` / `否`（正文末尾附 `点击「是」开始升级。`）。
- 错误文案：限流 `GitHub 接口限流，请稍后再试`；无包 `该版本没有适用于本机的安装包`；校验失败 `安装包校验失败（SHA-256 不匹配）`；macOS 非 bundle `当前不是从 GoForBuddy.app 运行，请手动下载新版本`；macOS 位置 `请先把 GoForBuddy.app 拖到"应用程序"文件夹再升级`；不可写 `程序所在目录不可写，请手动下载新版本`；忙碌 `正在执行模型操作，请稍后再试`；已最新 `已是最新版本（v{current}）`。
- 任何日志、错误信息都经现有脱敏（Swift `SensitiveData.redact` / Rust `Redactor`）；macOS `updater.log` 权限为 `0600`。
- 不改用户数据目录、`providers.json`、`credentials.json`、`probe-cache.json`、`~/.workbuddy/models.json`、`GoForBuddy.portable`、开机自启注册表。
- 不在本计划中修改版本号；Swift `-warnings-as-errors`、Rust `clippy --workspace --all-targets --locked -- -D warnings` 在 macOS 和 Windows 均必须通过。

## Review Focus

1. 程序位于不可写位置或非法运行路径（`C:\Program Files`、无写权限的 `/Applications`、裸二进制非 `.app`、App Translocation、DMG 挂载卷）：应在下载前就明确拒绝，什么都不改 → Task 3（`check_writable`）、Task 6（`checkInstallLocation`）。
2. 下载中断、chunked 超大包或重定向降级到 `http://`：旧版本继续运行，临时文件清理，不发生替换 → Task 2（`download_truncated_body_is_error_and_leaves_no_file`、`download_rejects_https_to_http_redirect`）、Task 5（`testAllowedURLs` + delegate 上限/重定向保护）。
3. 替换中途失败（旧进程未退出超时、改名失败、新进程拉不起来）：必须中止或回滚到旧程序并清理临时目录 → Task 3（`swap_rolls_back_when_new_missing`、`rollback_swap`）、Task 6（helper 脚本超时与 staged 缺失用例）。
4. 并发与模态重入（连点「立即升级」、确认弹窗打开期间收到后台事件或再点托盘/菜单、模型探活/写入进行中点升级）：单任务互斥、不触发 Rust 双重 `&mut` UB 或叠弹确认框 → Task 4（`update_menu_enabled` + `modal_open` 守卫 + `probe_in_flight` 守卫）、Task 7（`menu.autoenablesItems = false` + `promptingUpdate`/`updateInFlight`/`busy` 守卫）。
5. 已是最新版但线上缺少本机架构资产（如 Intel Mac 面对仅含 arm64 的 release）、或 GitHub 返回 403/429 限流/draft/prerelease：准确区分「已是最新版本」与「限流/无包」 → Task 1（`evaluate_up_to_date_ignores_missing_asset`、`prerelease_and_draft_are_rejected`）、Task 2（`rate_limited_status_maps_to_rate_limited`）、Task 5。

---

### Task 1: 共享契约 fixture + Rust 纯逻辑 `core::update`

**Files:**
- Create: `tests/contracts/update_fixtures.json`
- Create: `rust/crates/core/src/update.rs`
- Modify: `rust/crates/core/src/lib.rs`（加 `pub mod update;`）
- Test: `rust/crates/core/tests/update.rs`

**Interfaces:**
- Produces（Rust）：
  - `pub const DEFAULT_RELEASES_API: &str`、`pub const RELEASES_API_ENV: &str = "GOFORBUDDY_UPDATE_API"`、`pub const CHECKSUMS_ASSET: &str = "SHA256SUMS.txt"`
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)] pub struct Version { pub major: u64, pub minor: u64, pub patch: u64 }`，`Version::parse(&str) -> Option<Version>`，`impl Display`（输出 `0.5.0`，不带 `v`）
  - `pub struct ReleaseAsset { pub name: String, pub download_url: String, pub size: u64 }`
  - `pub struct ReleaseInfo { pub tag: String, pub version: Version, pub notes: String, pub html_url: String, pub assets: Vec<ReleaseAsset> }`
  - `pub enum Platform { MacOS { arch: String }, WindowsX64 }`
  - `pub struct UpdatePlan { pub release: ReleaseInfo, pub asset: ReleaseAsset, pub checksums: ReleaseAsset }`
  - `pub enum CheckOutcome { UpToDate { latest: Version }, Available(UpdatePlan) }`
  - `#[derive(thiserror::Error)] pub enum UpdateError { Network(String), RateLimited, Http(u16), Decode, NoRelease, NotEligible, MissingAsset, ChecksumMismatch, TooLarge, InsecureUrl(String), Io(String), Install(String) }`（`Display` 用 Global Constraints 的中文文案；`NoRelease` = `未找到正式发布版本`，`NotEligible` = `最新版本是预发布或草稿，已忽略`，`TooLarge` = `安装包大小超出限制`，`InsecureUrl` = `下载地址不安全：{0}`）
  - `pub fn parse_release(data: &[u8]) -> Result<ReleaseInfo, UpdateError>`
  - `pub fn expected_asset_name(platform: &Platform, version: Version) -> String`
  - `pub fn evaluate(current: Version, release: ReleaseInfo, platform: &Platform) -> Result<CheckOutcome, UpdateError>`
  - `pub fn parse_checksums(text: &str) -> BTreeMap<String, String>`
  - `pub fn sha256_file_hex(path: &Path) -> Result<String, UpdateError>`
  - `pub fn ensure_allowed_url(url: &str, allow_loopback_http: bool) -> Result<(), UpdateError>`
- Produces（fixture 结构，Task 5 也读）：
  ```json
  {
    "versionCompare": [{"a": "v0.4.2", "b": "0.4.10", "order": -1}, {"a": "1.0.0", "b": "v1.0.0", "order": 0}, {"a": "0.10.0", "b": "0.9.9", "order": 1}],
    "invalidVersions": ["", "0.4", "v0.4.2-beta.1", "abc", "1.2.3.4"],
    "release": { "tag_name": "v0.5.0", "draft": false, "prerelease": false, "body": "...", "html_url": "...",
                 "assets": [ {"name": "GoForBuddy-0.5.0-arm64.dmg", "browser_download_url": "https://github.com/westzhao13/go-for-buddy/releases/download/v0.5.0/GoForBuddy-0.5.0-arm64.dmg", "size": 1234},
                             {"name": "GoForBuddy-0.5.0-windows-x64-portable.zip", "browser_download_url": "https://github.com/westzhao13/go-for-buddy/releases/download/v0.5.0/GoForBuddy-0.5.0-windows-x64-portable.zip", "size": 2345},
                             {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/westzhao13/go-for-buddy/releases/download/v0.5.0/SHA256SUMS.txt", "size": 300} ] },
    "expectedAssets": {"macos-arm64": "GoForBuddy-0.5.0-arm64.dmg", "macos-x86_64": "GoForBuddy-0.5.0-x86_64.dmg", "windows-x64": "GoForBuddy-0.5.0-windows-x64-portable.zip"},
    "checksums": {"text": "<两行 sha256sum 输出，其中一行用 *name 二进制标记，含一个空行与一个大写 hex>", "expected": {"GoForBuddy-0.5.0-arm64.dmg": "<小写hex>", "GoForBuddy-0.5.0-windows-x64-portable.zip": "<小写hex>"}},
    "urls": {
      "prodAllowed": ["https://github.com/a", "https://api.github.com/a", "https://objects.githubusercontent.com/a", "https://release-assets.githubusercontent.com/a"],
      "prodRejected": ["http://github.com/a", "http://127.0.0.1:9000/a", "http://localhost/a", "https://evil.example.com/a", "https://notgithub.com/a", "ftp://github.com/a", "file:///etc/passwd", "not a url"],
      "overrideAllowed": ["https://github.com/a", "https://mirror.example.com/a", "http://127.0.0.1:9000/a", "http://localhost/a"],
      "overrideRejected": ["http://github.com/a", "http://example.com/a", "ftp://127.0.0.1/a", "file:///etc/passwd"]
    }
  }
  ```

- [ ] **Step 1: 写 fixture 和失败的测试** — `tests/update.rs` 用 `CARGO_MANIFEST_DIR` 向上 3 级定位 fixture（照抄 `session_golden.rs` 的 `session_fixture_path` 写法）。测试：
  - `version_compare_matches_fixture`：每条 `Version::parse(a).cmp(&Version::parse(b))` 等于 `order`
  - `invalid_versions_are_rejected`：全部 `parse == None`
  - `parse_release_reads_fixture`：`tag == "v0.5.0"`、`version == 0.5.0`、`assets.len() == 3`
  - `prerelease_and_draft_are_rejected`：把 fixture 的 `prerelease`/`draft` 分别改 `true` → `Err(NotEligible)`
  - `expected_asset_names_match_fixture`：三个平台键对上
  - `evaluate_returns_available_with_matching_assets`：current `0.4.2`、`WindowsX64` → `Available`，`asset.name` 为 zip、`checksums.name == "SHA256SUMS.txt"`
  - `evaluate_up_to_date_when_equal_or_newer`：current `0.5.0` 和 `0.6.0` 均为 `UpToDate { latest: 0.5.0 }`
  - `evaluate_up_to_date_ignores_missing_asset`：current `0.5.0`、`MacOS{x86_64}`（fixture 中无 x86_64 资产）仍返回 `Ok(UpToDate { latest: 0.5.0 })`
  - `evaluate_missing_asset_or_checksums_is_error`：current `0.4.2` 时删掉 dmg 或 SHA256SUMS → `Err(MissingAsset)`
  - `checksums_parse_matches_fixture`：`parse_checksums(text) == expected`
  - `sha256_file_hex_of_known_bytes`：写入 `b"abc"` 的临时文件 → `"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"`
  - `allowed_and_rejected_urls_match_fixture`：分别断言 `prodAllowed`/`prodRejected`（`allow_loopback_http = false`）与 `overrideAllowed`/`overrideRejected`（`allow_loopback_http = true`）

- [ ] **Step 2: 运行确认失败**
  Run: `cd rust && cargo test -p goforbuddy-core --test update`
  Expected: 编译失败（`update` 模块不存在）

- [ ] **Step 3: 实现 `rust/crates/core/src/update.rs`** — 用 `serde_json` 反序列化 GitHub 字段（`tag_name`、`draft`、`prerelease`、`body`（可为 null → 空串）、`html_url`、`assets[].name/browser_download_url/size`）；`evaluate` 先检查 `if release.version <= current { return Ok(CheckOutcome::UpToDate { latest: release.version }); }` 再查资产；`parse_checksums` 每行按空白切成 `hash` + `name`，去掉 `name` 前导 `*`，hash 必须是 64 位 hex，统一小写；`ensure_allowed_url(url, allow_loopback_http)` 用 `url::Url` 按 Global Constraints 校验 scheme 与 host（注意严格匹配 `.githubusercontent.com` 域后缀，不误放行 `evilgithubusercontent.com`）。

- [ ] **Step 4: 运行确认通过**
  Run: `cd rust && cargo test -p goforbuddy-core --test update && cargo clippy -p goforbuddy-core --all-targets --locked -- -D warnings`
  Expected: PASS，无 warning

- [ ] **Step 5: Commit**
  ```bash
  git add tests/contracts/update_fixtures.json rust/crates/core/src/update.rs rust/crates/core/src/lib.rs rust/crates/core/tests/update.rs
  git commit -m "feat(core): add release version check and asset selection"
  ```

---

### Task 2: Rust 网络层 `core::update_client`

**Files:**
- Create: `rust/crates/core/src/update_client.rs`
- Modify: `rust/crates/core/src/lib.rs`（加 `pub mod update_client;`）
- Test: `rust/crates/core/tests/update_client.rs`（axum mock server，结构仿照 `tests/usage_client.rs` 的 `spawn_server`）

**Interfaces:**
- Consumes: Task 1 的全部类型。
- Produces:
  - `pub const CHECK_TIMEOUT: Duration = 15s`、`DOWNLOAD_TIMEOUT: Duration = 300s`、`MAX_CHECKSUMS_BYTES: u64 = 64 * 1024`、`MAX_PACKAGE_BYTES: u64 = 100 * 1024 * 1024`
  - `#[derive(Clone)] pub struct UpdateClient`
  - `UpdateClient::new(current: Version) -> Self`（`allow_loopback_http = false`）
  - `UpdateClient::with_endpoint(endpoint: Url, current: Version, allow_loopback_http: bool) -> Self`
  - `UpdateClient::from_env(env: &BTreeMap<String, String>, current: Version) -> Self`（`GOFORBUDDY_UPDATE_API` 非空且可解析时启用 `allow_loopback_http = true`）
  - `pub async fn fetch_latest(&self) -> Result<ReleaseInfo, UpdateError>`
  - `pub async fn check(&self, platform: &Platform) -> Result<CheckOutcome, UpdateError>`（= `fetch_latest` + `evaluate`）
  - `pub async fn download_verified(&self, plan: &UpdatePlan, dir: &Path, on_progress: impl FnMut(u64, Option<u64>)) -> Result<PathBuf, UpdateError>`：返回 `dir/<asset.name>`

- [ ] **Step 1: 写失败的测试**
  - `fetch_sends_github_headers`：mock 收到 `accept == "application/vnd.github+json"`，`user-agent == "GoForBuddy/0.4.2"`
  - `rate_limited_status_maps_to_rate_limited`：403 和 429 → `Err(RateLimited)`
  - `not_found_maps_to_no_release`：404 → `Err(NoRelease)`
  - `check_available_against_mock_release`：mock 返回 fixture release（下载地址指向 mock 自身 `http://127.0.0.1:<port>/...`），`check(WindowsX64)` → `Available`
  - `download_verified_writes_file_when_checksum_matches`：mock 提供包字节 `b"package-bytes"` 和对应 SHA256SUMS → 返回路径存在且内容一致；`on_progress` 最后一次 `(13, Some(13))`
  - `download_checksum_mismatch_deletes_file`：SHA256SUMS 写错 hash → `Err(ChecksumMismatch)` 且 `dir` 下不存在该包与 `.part`
  - `download_truncated_body_is_error_and_leaves_no_file`：mock 声明 `content-length: 100` 只发 10 字节后断开 → `Err(Network(_))`，无残留文件
  - `download_rejects_oversized_content_length`：`content-length` 超过 `MAX_PACKAGE_BYTES` → `Err(TooLarge)`（不下载 body）
  - `download_rejects_insecure_url`：`download_url = "http://example.com/x"` → `Err(InsecureUrl(_))`，mock 未收到请求
  - `download_rejects_https_to_http_redirect`：mock 302 重定向到 `http://example.com/evil.zip` → `Err(InsecureUrl(_))`（不跟随重定向）
  - `from_env_overrides_endpoint`

- [ ] **Step 2: 运行确认失败**
  Run: `cd rust && cargo test -p goforbuddy-core --test update_client`
  Expected: 编译失败

- [ ] **Step 3: 实现** — 构建 `reqwest::Client` 时：
  - 使用 `redirect::Policy::custom`：最多 10 跳，每一跳用 `ensure_allowed_url(attempt.url().as_str(), allow_loopback_http)` 校验，不通过则 `attempt.error(UpdateError::InsecureUrl(...))`（并在请求错误映射中通过 `error.source()` 向下转型还原 `UpdateError::InsecureUrl`）。
  - 若 `endpoint` 的 host 为 `127.0.0.1` 或 `localhost`，调用 `.no_proxy()` 避免本地测试被系统代理截胡。
  - 下载先校验 URL、下 `SHA256SUMS.txt`（64 KB 上限），再流式 `response.chunk()` 写 `<dir>/<name>.part`，累计字节超 `MAX_PACKAGE_BYTES` 立即中止；完成后校验 hash，匹配才 `rename` 为正式名，任何失败都删除 `.part`。网络错误消息用 `Redactor` 脱敏。状态码映射：200 成功，403/429 → `RateLimited`，404 → `NoRelease`，其他 → `Http(code)`。

- [ ] **Step 4: 运行确认通过**
  Run: `cd rust && cargo test -p goforbuddy-core && cargo clippy --workspace --all-targets --locked -- -D warnings`
  Expected: PASS

- [ ] **Step 5: Commit**
  ```bash
  git add rust/crates/core/src/update_client.rs rust/crates/core/src/lib.rs rust/crates/core/tests/update_client.rs
  git commit -m "feat(core): fetch latest release and download verified package"
  ```

---

### Task 3: Windows 文件替换 `winshell::updater`

**Files:**
- Create: `rust/crates/winshell/src/updater.rs`（文件顶部加 `#![cfg_attr(not(windows), allow(dead_code))]`）
- Modify: `rust/crates/winshell/Cargo.toml`（加 `zip = { version = "2", default-features = false, features = ["deflate"] }`，`tempfile` 已在 dev-deps）
- Modify: `rust/crates/winshell/src/main.rs`（`mod updater;`）
- Modify: `rust/Cargo.lock`
- Test: `updater.rs` 内 `#[cfg(test)] mod tests`（纯文件系统逻辑，非 Windows 也可跑）

**Interfaces:**
- Produces:
  - `pub const EXE_NAME: &str = "GoForBuddy.exe"`、`pub const MAX_EXE_BYTES: u64 = 100 * 1024 * 1024`
  - `pub fn new_path(current_exe: &Path) -> PathBuf`（`GoForBuddy.exe.new`）、`pub fn old_path(current_exe: &Path) -> PathBuf`（`GoForBuddy.exe.old`）
  - `pub fn check_writable(dir: &Path) -> Result<(), String>`（失败返回 `程序所在目录不可写，请手动下载新版本`）
  - `pub fn extract_exe_from_zip(zip_path: &Path, dest: &Path) -> Result<(), String>`：只接受根目录条目 `GoForBuddy.exe`，流式复制上限 `MAX_EXE_BYTES`（通过 `Read::take(MAX_EXE_BYTES + 1)` 防 zip bomb，超限删除 `dest` 并报错）
  - `pub fn swap_executable(current_exe: &Path) -> Result<(), String>`：`current → .old`，`.new → current`，第二步失败把 `.old` 改回
  - `pub fn rollback_swap(current_exe: &Path) -> Result<(), String>`：删除/移走新 `current`，`.old → current`
  - `pub fn cleanup_stale(current_exe: &Path)` 与 `pub fn cleanup_stale_with_retry(current_exe: &Path, attempts: usize, delay: Duration)`：尽力删除 `.old` 和 `.new`（防病毒短暂锁文件时短暂重试）
  - `pub fn parse_after_update(args: &[String]) -> Option<u32>`：`["--after-update", "1234"] → Some(1234)`
  - `pub fn wait_for_pid_exit(pid: u32, timeout: Duration) -> bool`：
    - `#[cfg(windows)]`：`OpenProcess(PROCESS_SYNCHRONIZE, false, pid)` 失败视作旧进程已退出返回 `true`；否则 `WaitForSingleObject` 最多等待 `timeout`，关闭句柄并返回是否 `WAIT_OBJECT_0`
    - `#[cfg(not(windows))]`：stub 返回 `true`（保证 macOS 上 `cargo clippy --workspace` 编译通过）
  - `pub fn spawn_after_update(current_exe: &Path, old_pid: u32) -> Result<(), String>`：
    - `#[cfg(windows)]`：`Command::new(current_exe).args(["--after-update", &old_pid.to_string()]).creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS).spawn()`
    - `#[cfg(not(windows))]`：stub 返回 `Err("仅支持在 Windows 上自动重启升级".to_string())`

- [ ] **Step 1: 写失败的测试**（tempdir 中造假 exe 文件，内容分别为 `b"old"` / `b"new"`）
  - `extract_picks_root_exe_only`：zip 含 `GoForBuddy.exe`、`GoForBuddy.portable`、`nested/GoForBuddy.exe` → dest 内容为根 exe 的字节，目录中未出现 `.portable` 副本
  - `extract_errors_when_exe_missing`
  - `swap_replaces_and_keeps_old`：swap 后 current 内容 `new`，`.old` 内容 `old`，`.new` 不存在
  - `swap_rolls_back_when_new_missing`：没有 `.new` → `Err`，current 内容仍为 `old`，无 `.old`
  - `rollback_restores_old`：swap 后 rollback → current 内容 `old`
  - `cleanup_removes_leftovers` 和 `cleanup_is_noop_without_leftovers`
  - `portable_marker_untouched`：同目录 `GoForBuddy.portable` 在 extract + swap + cleanup 后仍存在且内容不变
  - `check_writable_ok_for_tempdir`；`#[cfg(unix)] check_writable_fails_for_readonly_dir`（chmod 0o555）
  - `parse_after_update_cases`：合法、缺 pid、非数字、其他参数

- [ ] **Step 2: 运行确认失败**
  Run: `cd rust && cargo test -p goforbuddy-winshell updater`
  Expected: 编译失败

- [ ] **Step 3: 实现上述函数**

- [ ] **Step 4: 运行确认通过**
  Run: `cd rust && cargo test -p goforbuddy-winshell && cargo clippy --workspace --all-targets --locked -- -D warnings`
  Expected: PASS

- [ ] **Step 5: Commit**
  ```bash
  git add rust/crates/winshell/src/updater.rs rust/crates/winshell/src/main.rs rust/crates/winshell/Cargo.toml rust/Cargo.lock
  git commit -m "feat(winshell): add executable swap with rollback for updates"
  ```

---

### Task 4: Windows 接线（状态、worker、托盘菜单、确认框、CLI、`--after-update`）

**Files:**
- Modify: `rust/crates/winshell/src/app.rs`（状态与文案）
- Modify: `rust/crates/winshell/src/worker.rs`（检查/安装任务、定时器、`WorkerHandle::spawn` 接收 `UpdateClient`）
- Modify: `rust/crates/winshell/src/tray.rs`（`MenuCommand::CheckUpdate = 1013`，菜单项放在版本号行上方）
- Modify: `rust/crates/winshell/src/main.rs`（菜单分发、无重入/无 UB 弹窗、安全退出、`--after-update` 启动分支、启动时 `cleanup_stale_with_retry`）
- Modify: `rust/crates/winshell/src/cli.rs`（`--check-update` 及帮助文本）
- Test: `app.rs` 内测试

**Interfaces:**
- Consumes: Task 2 `UpdateClient::from_env/check/download_verified`；Task 3 全部函数。
- Produces:
  - `app.rs`：`#[derive(Debug, Clone, PartialEq, Eq)] pub enum UpdateStatus { Idle, Checking, Available { version: String }, Downloading { percent: Option<u8> }, Installing }`；`AppSnapshot.update: UpdateStatus`（`initial` 中为 `Idle`）；`AppSnapshot::update_menu_text(&self) -> String`；`AppSnapshot::update_menu_enabled(&self) -> bool`；`pub fn update_prompt_text(version: &str, notes: &str) -> (String, String)`（标题 `升级到 v{ver}？`，正文含首段固定文案、最多 600 字符且最多 12 行的 notes、末尾 `点击「是」开始升级。`）
  - `UiCmd::CheckUpdate { manual: bool }`、`UiCmd::InstallUpdate`
  - `WorkerEvent::UpdatePrompt { version: String, notes: String }`、`WorkerEvent::RestartForUpdate`
  - `WorkerHandle::spawn(paths, port, update_client: UpdateClient, log, event_tx, wake_ui)`
  - `pub const UPDATE_INITIAL_DELAY: Duration = 20s`、`UPDATE_INTERVAL: Duration = 12h`（worker.rs）

- [ ] **Step 1: 写失败的测试**（`app.rs`）
  - `update_menu_text_matches_spec`：逐个状态断言文案为 Global Constraints 中的字符串（`Downloading{Some(42)}` → `下载更新 42%…`；`Downloading{None}` → `下载更新…`；`Available{"0.5.0"}` → `立即升级到 v0.5.0…`）
  - `update_menu_enabled_only_when_idle_or_available`：`Checking`/`Downloading`/`Installing` 为 false
  - `update_prompt_text_truncates_chars_and_lines`：700 个 `测` → notes 截断到 600 字符后接 `…`；20 行短 bullet（每行 5 字）→ 截断到 12 行后接 `…`；正文含首段与末尾「点击「是」开始升级。」

- [ ] **Step 2: 运行确认失败**
  Run: `cd rust && cargo test -p goforbuddy-winshell app::`
  Expected: 编译失败

- [ ] **Step 3: 实现 `app.rs` 部分并跑通测试**

- [ ] **Step 4: worker 接线** — `WorkerState` 增加 `update_plan: Option<UpdatePlan>`、`update_in_flight: bool`、`update_client: UpdateClient`（由 `run_gui` 调用 `UpdateClient::from_env(env_map, Version::parse(APP_VERSION).unwrap())` 传入 `WorkerHandle::spawn`）。行为：
  - `CheckUpdate{manual}`：若 `update_in_flight` 为 true 则忽略；若状态已是 `Available` 且 `manual`，直接从 `update_plan` 发 `UpdatePrompt`，不重复请求；否则置 `update_in_flight = true`、`Checking`，在 `bg_tasks` 调用 `check(&Platform::WindowsX64)`，经 `InternalEvent::UpdateChecked { manual, result }` 回主循环。`Available` → 存 plan、状态 `Available`，`manual` 时发 `UpdatePrompt`；`UpToDate` → `Idle`，`manual` 时发 `Notice`（`已是最新版本（v{current}）`）；`Err` → `Idle`，`manual` 时发错误 `Notice`，否则只写日志。
  - `InstallUpdate`：无 plan 或 `update_in_flight` 为 true 时忽略；若 `self.probe_in_flight` 为 true，发 `Notice`（`正在执行模型操作，请稍后再试`）并保持 `Available`；否则先在 `spawn_blocking` 中调用 `check_writable(exe_dir)`，然后下载到 `std::env::temp_dir()/GoForBuddy-update-<ver>-<pid>`，进度经内部事件更新 `Downloading{percent}`（每变化 1% 才 emit）；下载完成后置 `Installing`，在**单个 `tokio::task::spawn_blocking`** 中顺序执行 `cleanup_stale(exe)` → `extract_exe_from_zip(zip, new_path(exe))` → `swap_executable(exe)` → `spawn_after_update(exe, std::process::id())`（若 spawn 失败立即 `rollback_swap(exe)` 并返回错误）→ 删除临时目录；成功后发 `WorkerEvent::RestartForUpdate`。任何失败：删除临时目录与 `.new`、状态回 `Available`、`update_in_flight = false`、发错误 `Notice`。
  - 定时：`run_worker` 的 select 循环中加首次 `UPDATE_INITIAL_DELAY`、周期 `UPDATE_INTERVAL` 的 `tokio::time::interval_at`，触发 `CheckUpdate{manual:false}`。

- [ ] **Step 5: UI 接线（含防 UB 与防重入）** —
  - `tray.rs`：版本号行上方加 `MenuCommand::CheckUpdate`，文案和置灰取自 `snapshot.update_menu_text()` / `snapshot.update_menu_enabled()`。
  - `main.rs`：
    - `MenuCommand::CheckUpdate` 统一发 `self.worker.send(UiCmd::CheckUpdate { manual: true })`。
    - `HostState` 增加 `modal_open: bool`。`WM_TRAYICON` 在 `state.modal_open` 为 true 时直接忽略点击。
    - `handle_worker_events`：遇到 `WorkerEvent::RestartForUpdate` 时调用 `PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0))` 并立即 `return;`（绝不在遍历 `event_rx` 时直接 `DestroyWindow`）；遇到 `ShutdownComplete` 时调用 `self.finish_quit(true); return;`。
    - `handle_worker_events` 遇到需要弹窗的事件（`UpdatePrompt` / `Notice` / `WorkBuddyMissingAlert`）时，将弹窗数据返回给 `host_wnd_proc` 并 `break`：在 `host_wnd_proc` 里先设 `state.modal_open = true`，**结束对 `HostState` 的 `&mut` 借用后再调用 `MessageBoxW`**；弹窗返回后重新 `host_state_mut(hwnd)`，清 `modal_open = false`，若是 `UpdatePrompt` 且返回 `IDYES` 则发 `UiCmd::InstallUpdate`，并再 `PostMessageW(WM_APP_WORKER_EVENT)` 消费弹窗期间积压的事件。
    - `fn main()`：在 `if let Some(first) = args.first()` **之前**检查 `updater::parse_after_update(&args)`；若为 `Some(pid)`，调用 `updater::wait_for_pid_exit(pid, Duration::from_secs(15))` 后继续走 `run_gui`（不进 `cli::run_cli`）。`run_gui` 拿到 `SingleInstanceGuard` 后在后台线程调用 `cleanup_stale_with_retry(&current_exe, 5, Duration::from_millis(200))`。

- [ ] **Step 6: CLI** — `cli.rs` 加 `--check-update`（更新第 60 行帮助文案）：用 `UpdateClient::from_env(env_map, current)` 检查 `Platform::WindowsX64`，打印 `当前 v{cur}，最新 v{latest}：可升级（{asset}）` 或 `已是最新版本（v{cur}）` exit 0，错误打印 `检查更新失败：{err}` exit 1。

- [ ] **Step 7: 全量验证**
  Run: `cd rust && cargo test --workspace --locked && cargo fmt -- --check && cargo clippy --workspace --all-targets --locked -- -D warnings`
  Expected: PASS（Windows 专属 GUI 代码同步由 CI `rust-windows.yml` 编译验证）

- [ ] **Step 8: Commit**
  ```bash
  git add rust/crates/winshell/src
  git commit -m "feat(winshell): add check-for-update and one-click upgrade"
  ```

---

### Task 5: Swift 纯逻辑与网络 `UpdateCheck.swift`

**Files:**
- Create: `Sources/UpdateCheck.swift`
- Create: `tests/unit/UpdateCheckTests.swift`
- Modify: `tests/unit/main.swift`（调用 `UpdateCheckTests.run()`）

**Interfaces:**
- Consumes: `tests/contracts/update_fixtures.json`（Task 1）。
- Produces:
  - `struct AppVersion: Comparable, Hashable, CustomStringConvertible { let major, minor, patch: Int; init?(_ text: String) }`（`description` 为 `0.5.0`）
  - `struct ReleaseAsset: Equatable { let name: String; let downloadURL: URL; let size: Int }`
  - `struct ReleaseInfo { let tag: String; let version: AppVersion; let notes: String; let htmlURL: URL?; let assets: [ReleaseAsset] }`
  - `struct UpdatePlan { let release: ReleaseInfo; let asset: ReleaseAsset; let checksums: ReleaseAsset }`
  - `enum UpdateCheckOutcome { case upToDate(latest: AppVersion); case available(UpdatePlan) }`
  - `enum UpdateError: Error, CustomStringConvertible { case network(String), rateLimited, http(Int), decode, noRelease, notEligible, missingAsset, checksumMismatch, tooLarge, insecureURL(String), io(String), install(String) }`（文案与 Rust 一致）
  - `enum UpdateMenuState: Equatable { case idle, checking, available(String), downloading(Int?), installing; var title: String; var isEnabled: Bool }`
  - `enum UpdateCheck`：`static let defaultEndpoint: URL`；`static var endpoint: URL`（读 `GOFORBUDDY_UPDATE_API`）；`static var allowLoopbackHTTP: Bool`（`GOFORBUDDY_UPDATE_API` 非空时为 true）；`static var currentArch: String`（`#if arch(arm64)` → `arm64`，否则 `x86_64`）；`static func parseRelease(_ data: Data) -> Result<ReleaseInfo, UpdateError>`；`static func expectedAssetName(version: AppVersion, arch: String) -> String`；`static func evaluate(current: AppVersion, release: ReleaseInfo, arch: String) -> Result<UpdateCheckOutcome, UpdateError>`；`static func parseChecksums(_ text: String) -> [String: String]`；`static func sha256Hex(fileAt url: URL) throws -> String`；`static func isAllowed(_ url: URL, allowLoopbackHTTP: Bool) -> Bool`；`static func promptText(version: String, notes: String) -> (title: String, body: String)`；`static func fetchLatest(completion: @escaping (Result<ReleaseInfo, UpdateError>) -> Void)`；`static func download(_ plan: UpdatePlan, into dir: URL, progress: @escaping (Int?) -> Void, completion: @escaping (Result<URL, UpdateError>) -> Void)`

- [ ] **Step 1: 写失败的测试** — 用 `URL(fileURLWithPath: #filePath)` 向上 **3 级**（`tests/unit` → `tests` → 仓库根）读 `tests/contracts/update_fixtures.json`。测试与 Task 1 一一对应：`testVersionCompare`、`testInvalidVersions`、`testParseRelease`、`testPrereleaseAndDraftRejected`、`testExpectedAssetNames`（macOS 两个键）、`testEvaluateAvailable`（current `0.4.2`、arch `arm64` → asset 为 arm64 dmg）、`testEvaluateUpToDate`、`testEvaluateUpToDateIgnoresMissingAsset`（current `0.5.0`、arch `x86_64` → `.upToDate(latest: 0.5.0)`）、`testEvaluateMissingAsset`（current `0.4.2`、arch `x86_64` → `.missingAsset`）、`testChecksums`、`testSha256OfABC`（同 Task 1 的 hex）、`testAllowedURLs`（覆盖 `prodAllowed`/`prodRejected`/`overrideAllowed`/`overrideRejected`）；另加 `testMenuTitles`（逐个断言文案、`isEnabled`）和 `testPromptTruncation`（覆盖 600 字符截断与 12 行截断）。

- [ ] **Step 2: 运行确认失败**
  Run: `scripts/test.sh`
  Expected: 编译失败（类型不存在）

- [ ] **Step 3: 实现** —
  - 解析用 `JSONSerialization`（与 `UsageClient.swift` 风格一致）；`evaluate` 先比版本再查资产；`sha256Hex` 用 `CryptoKit.SHA256` 分块读取。
  - `fetchLatest` 与 `download` 均使用带自定义 `URLSessionTaskDelegate` / `URLSessionDownloadDelegate` 的 `URLSession(configuration: .ephemeral, ...)`，并在每次任务结束或失败时调用 `session.finishTasksAndInvalidate()` 防止 delegate 泄漏。
  - `willPerformHTTPRedirection` 校验重定向目标 `isAllowed(newURL, allowLoopbackHTTP: allowLoopbackHTTP)`，不通过则拒绝跳转并返回 `.insecureURL`。
  - `download`：先下 `SHA256SUMS.txt`（验 HTTP 200 与 ≤ 64 KB）；安装包下载时在 `didWriteData` 同时校验 `totalBytesExpectedToWrite > maxPackageBytes` 和 `totalBytesWritten > maxPackageBytes`（防 chunked 未知长度绕过上限），进度按 1% 变化节流回调；`didFinishDownloadingTo` 先验 `statusCode == 200` 再同步移入 `dir/<asset.name>.part`，算 SHA-256 匹配后原子改名为 `dir/<asset.name>`，任何失败删除 `.part`。

- [ ] **Step 4: 运行确认通过**
  Run: `scripts/test.sh`
  Expected: `✅ unit tests passed`

- [ ] **Step 5: Commit**
  ```bash
  git add Sources/UpdateCheck.swift tests/unit/UpdateCheckTests.swift tests/unit/main.swift
  git commit -m "feat(macos): add release check and verified download"
  ```

---

### Task 6: macOS 安装器 `Updater.swift`

**Files:**
- Create: `Sources/Updater.swift`
- Create: `tests/unit/UpdaterTests.swift`
- Modify: `tests/unit/main.swift`

**Interfaces:**
- Consumes: Task 5 `AppVersion`、`UpdateError`。
- Produces:
  - `enum InstallLocation: Equatable { case ok; case blocked(String) }`
  - `enum Updater`：
    - `static let expectedBundleID = "com.xiang.goforbuddy"`
    - `static let updaterLog: String`（`Const.logDir + "/updater.log"`）
    - `static func checkInstallLocation(bundlePath: String, isWritable: (String) -> Bool = FileManager.default.isWritableFile(atPath:)) -> InstallLocation`
    - `static func stageApp(fromDMG dmg: URL, into dir: URL) throws -> URL`（返回 `dir/GoForBuddy.app`）
    - `static func teamIdentifier(ofApp app: URL) -> String?`（解析 `codesign -dv --verbose=2` 的 stderr 中 `TeamIdentifier=`，`not set` 视为 nil）
    - `static func verifyBundleIdentity(app: URL, expectedVersion: AppVersion) throws`（读取 `app/Contents/Info.plist` 校验 `CFBundleIdentifier == expectedBundleID` 与 `CFBundleShortVersionString == expectedVersion.description`）
    - `static func verifySignature(dmg: URL, newApp: URL, currentApp: URL, expectedVersion: AppVersion) throws`
    - `static func helperScript(pid: Int32, staged: URL, target: URL, cleanupDir: URL, logPath: String, openCommand: String = "/usr/bin/open", maxWaitSteps: Int = 150) -> String`
    - `static func launchHelper(script: String, in dir: URL) throws`

- [ ] **Step 1: 写失败的测试**
  - `testLocationBlocksNonAppPath`：`/usr/local/bin` → `.blocked("当前不是从 GoForBuddy.app 运行，请手动下载新版本")`
  - `testLocationBlocksTranslocation`：`/private/var/folders/xx/AppTranslocation/ABC/d/GoForBuddy.app` → `.blocked("请先把 GoForBuddy.app 拖到\"应用程序\"文件夹再升级")`
  - `testLocationBlocksVolumes`：`/Volumes/Go for Buddy/GoForBuddy.app` → 同上
  - `testLocationBlocksUnwritableParentOrBundle`：分别构造「父不可写+包可写」和「父可写+包不可写」→ 均 `.blocked("程序所在目录不可写，请手动下载新版本")`
  - `testLocationOK`：`/Applications/GoForBuddy.app`、父与包均可写 → `.ok`
  - `testVerifyBundleIdentity`：在 tempdir 造最小 `Info.plist`，验证匹配通过、Bundle ID 不匹配抛 `.install`、版本号不匹配抛 `.install`
  - `testHelperScriptSwapsApp`：tempdir 下造 `target/GoForBuddy.app/marker`（内容 `old`）和 `staged/GoForBuddy.app/marker`（内容 `new`），pid 用已退出进程的 pid，`openCommand: "/usr/bin/true"`；同步执行 `/bin/bash -c <script>`，断言 exit 0、target marker 为 `new`、`.GoForBuddy.app.old` 与 `.GoForBuddy.app.new` 不存在、`cleanupDir` 已删除、日志文件权限为 `0600` 且含 `升级完成`
  - `testHelperScriptKeepsOldWhenStagedMissing`：staged 不存在 → exit 非 0，target marker 仍为 `old`，`cleanupDir` 已清理，日志含 `升级失败`
  - `testHelperScriptAbortsIfOldPidStaysAlive`：起一个 `/bin/sleep 5` 子进程传其 pid、`maxWaitSteps: 2` → 脚本超时返回非 0，target marker 仍为 `old`，日志含 `旧进程未退出`（测试结束 kill sleep 子进程）
  - `testHelperScriptHandlesSpacesAndCustomName`：target 为 `with space/GoForBuddy 2.app` 时同样成功
  - `testTeamIdentifierOfAdHocApp`：对 `build/GoForBuddy.app`（若不存在则跳过）返回 nil

- [ ] **Step 2: 运行确认失败**
  Run: `scripts/test.sh`
  Expected: 编译失败

- [ ] **Step 3: 实现**
  - `checkInstallLocation`：依次校验 `pathExtension == "app"` → 非 `/AppTranslocation/` 且非 `/Volumes/` → `isWritable(bundlePath) && isWritable(parentPath)`。
  - `stageApp`：`hdiutil attach <dmg> -nobrowse -readonly -noautoopen -mountpoint <dir>/mnt`；`ditto <mnt>/GoForBuddy.app <dir>/GoForBuddy.app`；`defer` 中 `hdiutil detach <mnt> -force`；挂载卷里没有 `GoForBuddy.app` → `UpdateError.install("安装包内未找到 GoForBuddy.app")`。
  - `verifySignature`：
    1. `try verifyBundleIdentity(app: newApp, expectedVersion: expectedVersion)`。
    2. 对 `newApp` 跑 `codesign --verify --deep --strict`（失败 → `.install("新版本签名校验失败")`）。
    3. 当 `let currentTeam = teamIdentifier(ofApp: currentApp)` 非 nil（Developer ID 正式版）：对 `dmg` 跑 `codesign --verify --strict` 与 `spctl -a -t open --context context:primary-signature`（离线复用 DMG 上 stapled 的公证票据，失败 → `.install("新版本未通过 Gatekeeper 校验")`），再要求 `teamIdentifier(ofApp: newApp) == currentTeam`（否则 `.install("新版本签名者与当前版本不一致")`）。
  - `helperScript` 逻辑（所有路径用单引号转义；`NAME = target.lastPathComponent`，`NEW = <父目录>/.\(NAME).new`，`OLD = <父目录>/.\(NAME).old`）：
    ```bash
    set -u
    umask 077
    trap '' HUP
    mkdir -p "$(dirname "$LOG")"
    log() { echo "[$(date '+%Y-%m-%d %H:%M:%S')] $*" >> "$LOG"; }
    cleanup() { rm -rf "$CLEANUP"; }
    trap cleanup EXIT
    for _ in $(seq 1 "$MAX_WAIT_STEPS"); do kill -0 "$PID" 2>/dev/null || break; sleep 0.2; done
    if kill -0 "$PID" 2>/dev/null; then log "升级失败：旧进程未退出"; exit 1; fi
    [ -d "$STAGED" ] || { log "升级失败：未找到新版本"; exit 1; }
    rm -rf "$NEW" "$OLD"
    ditto "$STAGED" "$NEW" || { log "升级失败：复制新版本失败"; rm -rf "$NEW"; exit 1; }
    mv "$TARGET" "$OLD" || { log "升级失败：无法移动旧版本"; rm -rf "$NEW"; exit 1; }
    if ! mv "$NEW" "$TARGET"; then mv "$OLD" "$TARGET"; log "升级失败：已回滚"; exit 1; fi
    rm -rf "$OLD" "$CLEANUP"
    trap - EXIT
    log "升级完成"
    "$OPEN" -n "$TARGET"
    ```
  - `launchHelper`：脚本写入 `dir/upgrade.sh`（0700），`Process` 运行 `/bin/bash upgrade.sh`，stdin/stdout/stderr 指向 `/dev/null`，不等待。

- [ ] **Step 4: 运行确认通过**
  Run: `scripts/test.sh`
  Expected: `✅ unit tests passed`

- [ ] **Step 5: Commit**
  ```bash
  git add Sources/Updater.swift tests/unit/UpdaterTests.swift tests/unit/main.swift
  git commit -m "feat(macos): stage, verify and swap app bundle for updates"
  ```

---

### Task 7: macOS 菜单、自动检查、确认框与 CLI

**Files:**
- Modify: `Sources/GoForBuddy.swift`（`AppDelegate`：菜单项、`autoenablesItems = false`、定时器、流程、升级前停代理）
- Modify: `Sources/Entry.swift`（`--check-update`）

**Interfaces:**
- Consumes: Task 5 `UpdateCheck.*`、`UpdateMenuState`；Task 6 `Updater.*`。
- Produces: `AppDelegate` 私有状态 `updateItem: NSMenuItem!`、`updateState: UpdateMenuState`、`updatePlan: UpdatePlan?`、`updateInFlight: Bool`、`promptingUpdate: Bool`；方法 `@objc private func checkOrInstallUpdate()`、`private func checkForUpdates(manual: Bool)`、`private func confirmAndInstall(_ plan: UpdatePlan)`、`private func installUpdate(_ plan: UpdatePlan)`。

- [ ] **Step 1: 菜单** — 在 `installMenu()` 中设 `menu.autoenablesItems = false`（确保 `isEnabled = false` 不会被 AppKit 自动重置，同时确认 `startItem`/`stopItem`/`probeItem`/`manualWriteItem` 在 `installMenu()` 中按当前状态初始化，之后由 `refresh()`/`setBusy()` 维护）；在版本号 `about` 项之前插入 `updateItem`（文案/可用性取 `updateState.title/isEnabled`）；`installMenu()` 被重建时保留当前更新状态。

- [ ] **Step 2: 检查流程** — `applicationDidFinishLaunching` 中 20 秒后 `checkForUpdates(manual: false)`，再加 12 小时重复 `Timer`。`checkForUpdates`：`updateInFlight || promptingUpdate` 为 true 时返回；状态 `.checking` → `UpdateCheck.fetchLatest` + `evaluate(current: AppVersion(Const.version)!, …, arch: UpdateCheck.currentArch)`；回主线程：`available` → 存 plan、状态 `.available(ver)`，`manual` 时调用 `confirmAndInstall`；`upToDate` → `.idle`，`manual` 时 HUD `✓ 已是最新版本（v{current}）`；失败 → `.idle`，`manual` 时 HUD `✕ 检查更新失败：{err}`，否则只 `Log.write`。

- [ ] **Step 3: 点击与安装流程** —
  - `checkOrInstallUpdate`：若 `updateInFlight || promptingUpdate` 直接返回；已有 plan 则 `confirmAndInstall`，否则 `checkForUpdates(manual: true)`。
  - `confirmAndInstall`：若 `busy` 为 true，HUD 显示 `正在执行模型操作，请稍后再试` 并返回；置 `promptingUpdate = true`（`defer { promptingUpdate = false }`）；调 `NSApp.activate(ignoringOtherApps: true)`；先 `Updater.checkInstallLocation(bundlePath: Bundle.main.bundlePath)`，blocked 则 `NSAlert` 显示原因并附「打开下载页面」按钮（打开 `release.htmlURL`）；ok 则用 `UpdateCheck.promptText` 弹 `NSAlert`（`立即升级` / `取消`），点「立即升级」后调用 `installUpdate`。
  - `installUpdate`（后台队列，`updateInFlight = true`）：临时目录 `FileManager.default.temporaryDirectory/GoForBuddy-update-<UUID>` → `UpdateCheck.download`（进度 → `.downloading(p)`）→ `.installing` → `Updater.stageApp` → `Updater.verifySignature(dmg:newApp:currentApp: Bundle.main.bundleURL, expectedVersion: plan.release.version)` → `let stopMsg = self.stopServer(); Log.write("升级前停止代理：\(stopMsg)")`（同时停内置代理与外部托管 `--serve`）→ `Updater.launchHelper(script: helperScript(pid: getpid(), staged:, target: Bundle.main.bundleURL, cleanupDir: tmp, logPath: Updater.updaterLog), in: tmp)` → 主线程 `Log.write("开始升级到 v{ver}，应用将退出并自动重启")` 后 `NSApp.terminate(nil)`。任何失败：删除临时目录、状态回 `.available(ver)`、`updateInFlight = false`、HUD 显示错误并写日志。

- [ ] **Step 4: CLI** — `Entry.swift` 加 `case "--check-update"`：用 `DispatchSemaphore` 同步等待 `fetchLatest`，经 `SensitiveData.print` 输出与 Task 4 Step 6 相同的中文文案和退出码。

- [ ] **Step 5: 构建与测试**
  Run: `GOFORBUDDY_NO_REOPEN=1 scripts/build.sh && scripts/test.sh && build/GoForBuddy.app/Contents/MacOS/GoForBuddy --check-update`
  Expected: 构建成功；`✅ unit tests passed`；CLI 输出 `已是最新版本（v0.4.2）` 或可升级提示（取决于线上 release），exit 0

- [ ] **Step 6: Commit**
  ```bash
  git add Sources/GoForBuddy.swift Sources/Entry.swift
  git commit -m "feat(macos): add check-for-update menu and one-click upgrade"
  ```

---

### Task 8: 文档与端到端验证

**Files:**
- Modify: `README.md`、`README_EN.md`（功能亮点、菜单功能表、CLI 列表加 `--check-update`）
- Modify: `docs/USAGE.md`（新增「检查更新与升级」一节：触发时机、校验与安全边界、数据不变、失败回滚、位置限制、`updater.log`、`GOFORBUDDY_UPDATE_API`）
- Create: `tests/update-e2e/mock_release.py`、`tests/update-e2e/README.md`

**Interfaces:**
- Consumes: 前述所有任务。
- Produces: `mock_release.py --dir <assets_dir> --tag v<ver> --port 9911`：在 `127.0.0.1:<port>` 提供 `/releases/latest`（GitHub 形状 JSON，下载地址指向自身）、各资产文件和自动生成的 `SHA256SUMS.txt`；`--bad-checksum` 开关故意写错 hash。

- [ ] **Step 1: 写 `mock_release.py` 与 README**（仅标准库 `http.server`；README 注明 macOS 需直接运行 bundle 内二进制以传入 `GOFORBUDDY_UPDATE_API`）

- [ ] **Step 2: macOS 端到端（成功路径）**
  1. 临时把 `Const.version` 和 `Info.plist` 改为 `9.9.9`，`scripts/package-macos.sh` 生成 `dist/GoForBuddy-9.9.9-arm64.dmg`，再 `git checkout Sources/GoForBuddy.swift scripts/Info.plist` 还原。
  2. `python3 tests/update-e2e/mock_release.py --dir dist --tag v9.9.9 --port 9911`
  3. 把当前版本 `build/GoForBuddy.app` 复制到 `~/Applications/`，运行 `GOFORBUDDY_UPDATE_API=http://127.0.0.1:9911/releases/latest ~/Applications/GoForBuddy.app/Contents/MacOS/GoForBuddy`。
  4. 菜单点「检查更新…」→ 确认框 → 立即升级。
  5. 验证后清理 `dist/GoForBuddy-9.9.9-arm64.dmg` 与临时测试副本。
  Expected: 应用退出并自动重启，菜单底部显示 `Go for Buddy 9.9.9`；`~/Library/Application Support/GoForBuddy/` 下文件修改时间不变；`updater.log` 权限 `0600` 且含 `升级完成`；代理自动恢复运行。

- [ ] **Step 3: macOS 端到端（失败路径）** — `--bad-checksum` 重跑。
  Expected: HUD 显示 `安装包校验失败（SHA-256 不匹配）`，应用不退出，版本不变，临时目录被清理。

- [ ] **Step 4: Windows 端到端（在 Windows 机器上执行，按 README 步骤）** — 用 `build-windows.ps1 -Package` 打出 9.9.9 包，启动 mock，便携目录运行旧版，`set GOFORBUDDY_UPDATE_API=...`，点击升级。
  Expected: 托盘图标短暂消失后重新出现，版本为 9.9.9；同目录 `GoForBuddy.portable` 与数据文件不变，无 `.old`/`.new` 残留；`--bad-checksum` 时提示校验失败且 exe 未变。

- [ ] **Step 5: 全量回归**
  Run: `scripts/test.sh && (cd rust && cargo test --workspace --locked && cargo fmt -- --check && cargo clippy --workspace --all-targets --locked -- -D warnings)`
  Expected: 全部 PASS

- [ ] **Step 6: Commit**
  ```bash
  git add README.md README_EN.md docs/USAGE.md tests/update-e2e
  git commit -m "docs: document in-app update and add e2e mock release server"
  ```
