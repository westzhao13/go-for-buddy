# Windows Support Plan — Go for Buddy

> 状态：待确认。Phase 0 通过前不进入实现。
> 基线：macOS Swift 0.3.1（M2 已交付）。本文所有行为契约以 `Sources/*.swift` 现状为准，不凭记忆重写。

## 0. 相对原 Spec 的关键修订

1. **新增 Phase 0（go/no-go 硬门槛）**：先提取行为契约，并实测 WorkBuddy 在 Windows 上的配置路径、格式与热重载。WorkBuddy Windows 行为未确认前，不写代理或写入代码。
2. **schema 锁定 v2**：不做 v3。Rust 直接读写现有 `providers.json` v2 与 `active-provider.json`，与 macOS 保持同一契约，避免双实现双 schema。
3. **路由补齐 `/health`**：托盘状态依赖本地探活。`GET /` 与 `GET /health` 是本地路由，不转发上游。
4. **`x-opencode-session` 升级为逐字节契约**：派生算法 + golden fixtures 进 Rust 测试。禁止实现者按"注入一个头"自由发挥。
5. **代理生命周期写死**：tokio 任务跑在 winshell 进程内；单实例锁防双启动；端口冲突只报错，绝不杀陌生进程。
6. **CI 与托盘 E2E 拆开**：headless core/proxy 集成测试进 CI；托盘真机验收走脚本化手动清单。
7. **打包统一走 Tauri 2 bundler**：产出 portable zip + MSI（WiX），不叠加 cargo-wix 造成两套打包脚本。

## 1. 范围

**In scope**

- `rust/` workspace：`core`、`proxy`、`winshell` 三个 crate。
- 核心逻辑：配置 v2、凭据、用量、模型发现/探活、WorkBuddy 写入、session 派生。
- Windows Tauri 2 托盘应用、配置窗口、单实例、日志。
- portable zip + MSI 打包；Windows/macOS CI（headless 部分）。
- 行为契约文档与 golden fixtures。

**Out of scope**

- 替换 macOS AppKit 壳（本阶段保持原样）。
- Windows 自定义供应商 UI（core 保留能力，UI 隐藏）。
- 自动更新、Windows service 模式、Linux。
- 代码签名（无证书阶段明示接受 SmartScreen 提示）。

## 2. 架构与 Windows 路径

| 模块 | 内容 |
|---|---|
| `rust/crates/core` | 纯业务逻辑：config v2、credentials、usage、models、probe、session、workbuddy |
| `rust/crates/proxy` | axum HTTP 服务器与上游转发，只依赖 core 的契约类型 |
| `rust/crates/winshell` | Tauri 2 应用、托盘、配置窗口、进程内代理管理 |
| HTTP 栈 | server `axum` + `tokio`；client `reqwest` + `rustls` |

| 数据 | Windows 位置 |
|---|---|
| providers / active / probe-cache | `%APPDATA%\GoForBuddy\providers.json`、`active-provider.json`、`probe-cache.json` |
| 日志 | `%LOCALAPPDATA%\GoForBuddy\logs\goforbuddy.log`（5MB 滚动，保留 `.1`） |
| API Key | Windows Credential Manager：service `GoForBuddy`，account `opencode-go` |
| WorkBuddy | 候选 `%USERPROFILE%\.workbuddy\models.json`，**Phase 0 实测确认** |

决策：代理不是独立进程。winshell 内持有一个可启停的 tokio 任务；退出应用即停代理。单实例用 named mutex / Tauri single-instance 插件实现；第二个实例只提示已运行并退出。

## 3. Phase 0 — 契约提取 + WorkBuddy Windows spike

**目标**：把"意图"变成"契约"。Phase 0 独立交付，产出可 review 的文档与 fixture；WorkBuddy 实测不通过则整个 Windows 计划暂停并回报。

1. **提取 session 派生契约**
   - File: `docs/contracts/session.md`
   - Action: 从 `Sources/PyJSON.swift` 与 `tests/parity` 提取算法规范：种子、Python 兼容 JSON dump（排序、分隔符、转义、浮点）、SHA256 截断、非 JSON fallback。
   - Why: session id 影响 prompt cache 与路由，错一个转义字符都不会有编译错误，只会静默退化。
   - Dependencies: None
   - Risk: Medium（算法细节多，但已有实现可抄）

2. **固化 session golden fixtures**
   - File: `tests/contracts/session_fixtures.json`
   - Action: 移植现有 10 条 parity fixtures，并补齐 unicode、嵌套对象、数字格式、缺 `model`、非 JSON body、空 messages 等边界，每条记录 input body + 期望 session id。
   - Why: Rust 实现必须有逐字节对齐的客观判据。
   - Dependencies: 0.1
   - Risk: Low

3. **WorkBuddy Windows 实测**
   - File: `docs/contracts/workbuddy-windows.md`
   - Action: 在 Windows 10/11 安装 WorkBuddy，确认配置路径、`models.json` 字段格式、写入后是否热重载；记录截图或文件证据。若路径不是候选值，更新第 2 节表格。
   - Why: 这是 Windows 版核心价值的前提，不能靠 macOS 路径类推。
   - Dependencies: None
   - Risk: High（可能发现 WorkBuddy Windows 不兼容，触发 go/no-go）

4. **固化 HTTP 与配置契约**
   - File: `docs/contracts/http.md`、`docs/contracts/config-v2.md`
   - Action: 按第 5/6 节矩阵逐条落文档，并附 Swift 证据行号；明确损坏配置必须显式报错、绝不静默回退 preset。
   - Why: axum/reqwest 默认行为与现有代理不同，必须先写死后再实现。
   - Dependencies: None
   - Risk: Low

**Phase 0 exit**：四份契约文档齐全；WorkBuddy Windows 路径与热重载有实测证据；schema v2 决策确认。任何一项缺失，不进入 Phase 1。

## 4. Phase 1 — Rust core（契约先行）

1. **搭 workspace**
   - File: `rust/Cargo.toml`、`rust/crates/core/Cargo.toml`
   - Action: 建空 workspace 与 core crate，开启 `deny(warnings)` 级别的 clippy 门（CI 阶段执行）。
   - Dependencies: Phase 0
   - Risk: Low

2. **实现 session 派生**
   - File: `rust/crates/core/src/session.rs`、`rust/crates/core/tests/session_golden.rs`
   - Action: 严格按 `docs/contracts/session.md` 实现，用 `session_fixtures.json` 全量断言。
   - Why: 这是跨语言移植最容易走样、后果最隐蔽的一块。
   - Dependencies: 1.1
   - Risk: High

3. **实现配置 v2**
   - File: `rust/crates/core/src/config.rs`、`rust/crates/core/src/provider.rs`
   - Action: 读写 `providers.json` v2 + `active-provider.json`；移植校验：id 正则、去重、URL 合法、上游禁止指向本代理端口、preset 上游/UA/会话头只读、custom 校验；损坏配置返回显式错误。
   - Why: 锁 v2 避免 schema 漂移；显式报错是现有产品语义。
   - Dependencies: 1.1
   - Risk: Medium

4. **实现凭据抽象**
   - File: `rust/crates/core/src/credentials.rs`
   - Action: 定义 `CredentialStore` trait（get/set/remove，key trim，空值删除）；Windows 实现用 `keyring`（service `GoForBuddy`，account `opencode-go`）；测试实现用内存 map，不落明文文件。
   - Why: Windows 不引入明文 key 文件；trait 让 headless 测试可跑。
   - Dependencies: 1.1
   - Risk: Medium

5. **实现 usage**
   - File: `rust/crates/core/src/usage.rs`、`rust/crates/core/src/http.rs`
   - Action: 请求 `https://opencode.ai/zen/go/v1/usage`，`Authorization: Bearer <key>`，UA 固定；解析 rolling/weekly/monthly 的 `status`、`percent`（clamp 0-100）、`resetsAt`（秒/毫秒 epoch 或 ISO8601）。
   - Dependencies: 1.4
   - Risk: Low

6. **实现模型元数据解析**
   - File: `rust/crates/core/src/models.rs`
   - Action: 解析 `/v1/models` 返回：id、name、type、limit.context、modalities.input 图片、capabilities.tools.supported、go 配额/区域/训练、recommended_api。
   - Dependencies: None
   - Risk: Low

**Phase 1 测试**：session golden 全绿；config v2 快照测试（合法/损坏/自指端口/preset 篡改）；credentials trait 测试；usage 解析 fixture（含异常 percent 与时间格式）；models 解析 fixture。

## 5. Phase 2 — proxy（先写行为矩阵，后写服务器）

### HTTP 契约矩阵（实现依据）

| 项 | 规则 |
|---|---|
| 监听 | 仅 `127.0.0.1:8787`；测试可用 `GOFORBUDDY_PORT` 覆盖 |
| `GET /`、`GET /health` | 本地返回 `{"ok":true,"bridge":"opencode-go"}`，不转发 |
| `GET /v1/models` | 转发上游 `{base}/models`，query 透传 |
| `POST /v1/chat/completions` | 转发上游 `{base}/chat/completions` |
| 其他 method/path | `404`，`{"error":{"message":"unknown path: ...","type":"bridge_error"}}` |
| 路径安全 | 拒绝 `..`、`//`、`%2e` 及解码后等价形式 |
| URL 拼接 | 去掉请求的 `/v1` 前缀，追加到 base path（base 已含 `/v1`） |
| 请求体上限 | 32 MiB；头上限 64 KiB |
| 请求 chunked | 返回 `411` bridge_error（明确要求 Content-Length） |
| 流式判定 | 只看请求 JSON body 中 `"stream": true`（布尔 true），不看 Accept |
| 流式响应 | 透传上游 status + Content-Type，`Cache-Control: no-cache`、`Connection: close`，HTTP chunked 逐块转发 |
| 非流式响应 | 整体缓冲，带 Content-Length 返回 |
| 上游连接失败（未发头） | `502` bridge_error JSON |
| 客户端断开 | 取消上游任务，不计为成功 |
| 超时 | 600s（请求与资源级都覆盖） |

### 头部契约

| 头 | 规则 |
|---|---|
| `Authorization` | 一律覆盖为 `Bearer <真实 key>`；key 为空则不设置 |
| `Content-Type` | 固定 `application/json` |
| `Accept` | 透传客户端值，缺省 `application/json` |
| `User-Agent` | 固定 `opencode-go-bridge/1.0 (WorkBuddy)`，逐字符一致 |
| `x-opencode-session` | 仅 POST + preset 注入，值来自 core session 模块 |
| 其他客户端头 | 全部丢弃 |
| 日志 | 永不记录 Authorization / API key |

1. **路由层**
   - File: `rust/crates/proxy/src/router.rs`
   - Action: 实现上表中的本地/转发/404 分流与路径安全检查。
   - Dependencies: Phase 1
   - Risk: Medium

2. **头部与上游请求构造**
   - File: `rust/crates/proxy/src/headers.rs`、`rust/crates/proxy/src/upstream.rs`
   - Action: 实现头部覆盖表与 URL 拼接规则；单元测试逐头断言。
   - Dependencies: 2.1
   - Risk: Medium

3. **流式转发**
   - File: `rust/crates/proxy/src/stream.rs`
   - Action: 按请求体判定流式；SSE 逐块 chunked 转发；上游失败前未发头时返回 502；传播取消。
   - Dependencies: 2.2
   - Risk: High

4. **服务器装配**
   - File: `rust/crates/proxy/src/server.rs`
   - Action: 绑定 loopback、32MiB/64KiB 限制、411 chunked 拒绝、600s 超时、日志钩子。
   - Dependencies: 2.1-2.3
   - Risk: Medium

5. **mock upstream 集成测试**
   - File: `rust/crates/proxy/tests/integration.rs`
   - Action: 起本地 mock 上游，覆盖 models、非流式 chat、流式 chat、上游 401/403/500、连接拒绝、客户端断开、query 透传。
   - Dependencies: 2.4
   - Risk: Medium

**Phase 2 测试**：路由矩阵、头部逐项断言、session 头来自 golden 模块、流式 chunk 帧、取消传播、体积与 chunked 限制、mock 上游全链路。此阶段不依赖 Windows 壳，可在 CI headless 跑。

## 6. Phase 3 — 探活 + WorkBuddy 写入

1. **探活**
   - File: `rust/crates/core/src/probe.rs`
   - Action: 只探测 `type == "chat"` 模型；最小请求 + 假工具；并发探活；成功缓存 24h、失败缓存 30min；缓存键含 provider id / 上游 / 模型 id；失败原因保留原文并给出可操作提示。
   - Dependencies: Phase 1 models + Phase 2 proxy（探活走本地代理）
   - Risk: Medium

2. **WorkBuddy 写入**
   - File: `rust/crates/core/src/workbuddy.rs`
   - Action: 按第 3 节契约实现：
     - 路径用 Phase 0 实测值；
     - 兼容 `{"models":[...]}` 与 WorkBuddy 规范化后的顶层数组 `[...]` 两种形状，写入保持文件原有形状（2026-12-10 macOS 实测：WorkBuddy 会在采纳文件后重写为顶层数组）；
     - `providerId == opencode-go` 的行整体替换；无 `providerId` 但 `vendor == OpenCode Go` 的旧行收编；其余行保留；
     - 空可用模型列表直接拒绝，不改文件；
     - 写前备份，原子替换，读回校验，只留最近 5 份备份；
     - 条目字段：`id/name/vendor/providerId/apiKey="bridge"/url=http://127.0.0.1:8787/v1/chat/completions/supportsToolCall/supportsImages`；显示名加 ` (Go)` 后缀并按现有规则截断；
     - JSON pretty + sorted keys。
   - Why: 保留 foreign 条目与拒绝空写入是现有安全语义，必须移植。
   - Dependencies: Phase 0 实测 + Phase 1
   - Risk: Medium

3. **写入测试**
   - File: `rust/crates/core/tests/workbuddy.rs`
   - Action: 覆盖首次创建、替换 own、保留 foreign、收编 legacy、空列表拒绝、损坏文件拒绝、备份轮转、原子性（模拟替换失败）、读回校验、key 永不出现。
   - Dependencies: 3.2
   - Risk: Low

**Phase 3 测试**：探活并发与缓存 TTL；WorkBuddy 全场景表驱动测试；真实 Windows WorkBuddy 手工冒烟（写入后立即看到模型并完成一次对话）。

## 7. Phase 4 — Windows Tauri 壳

1. **Tauri 2 骨架与单实例**
   - File: `rust/crates/winshell/src/main.rs`、`tauri.conf.json`
   - Action: 建 Tauri 2 应用；接 single-instance 插件；第二实例提示"已在运行"后退出。
   - Dependencies: Phase 2
   - Risk: Medium

2. **进程内代理管理**
   - File: `rust/crates/winshell/src/proxy_manager.rs`
   - Action: 托管 proxy tokio 任务；start/stop 暴露给 UI；启动失败（端口被占）只报错，不查杀也不终止占用进程；状态从进程内句柄读取，`/health` 作为辅助探活。
   - Dependencies: 7.1
   - Risk: Medium

3. **托盘菜单**
   - File: `rust/crates/winshell/src/tray.rs`
   - Action: 一行用量 `5 hours xx% Weekly xx% Monthly xx%`、代理状态、start/stop、配置 API、探活、写入 WorkBuddy、打开日志、退出。菜单打开与每 5 分钟刷新用量；失败显示 `--`，错误放 tooltip。
   - Dependencies: 7.2 + Phase 3
   - Risk: Medium

4. **配置窗口**
   - File: `rust/crates/winshell/src/config_window.rs`
   - Action: 只显示 OpenCode Go API Key；保存即写 keyring 并重启代理；不出现自定义供应商选项。
   - Dependencies: 7.3
   - Risk: Low

**Phase 4 测试**：单实例双启动行为；托盘动作冒烟（真机）；key 保存后代理拿到新值；用量刷新与失败态；无 key 日志检查。

## 8. Phase 5 — 打包、CI 与验收

1. **打包**
   - File: `rust/crates/winshell/tauri.conf.json`、`.github/workflows/windows.yml`
   - Action: Tauri bundler 产出 portable zip + MSI（WiX）；MSI 未签名，发布说明明示 SmartScreen 提示。
   - Dependencies: Phase 4
   - Risk: Medium

2. **CI（headless）**
   - File: `.github/workflows/windows.yml`
   - Action: `windows-latest` + `macos-latest` 跑 fmt、clippy、workspace tests、proxy mock 集成；上传 zip/MSI；MSI 用 `msiexec /qn` 静默安装后校验文件存在再卸载。
   - Why: 托盘 GUI 交互在 hosted runner 不可靠，CI 只承诺它能兑现的部分。
   - Dependencies: 8.1
   - Risk: Medium

3. **真机验收清单**
   - File: `docs/windows-acceptance.md`
   - Action: Windows 10 与 11 各跑一遍：安装/启动/单实例/保存 key/启停代理/探活/写入 WorkBuddy/WorkBuddy 实际发一次流式对话/用量三档显示/日志无 key/卸载干净。每项记录证据。
   - Dependencies: 8.1-8.2
   - Risk: Medium

**Phase 5 测试**：CI 全绿并产出两个安装件；msiexec 静默安装冒烟通过；两台真机验收清单全部勾选。

## 9. 测试策略总表

| 层 | 内容 | 运行环境 |
|---|---|---|
| Unit | session golden、config v2、credentials、usage、models、probe 缓存 | CI，headless |
| Integration | mock upstream：路由、头、流式、取消、错误、query | CI，headless |
| WorkBuddy | 表驱动写入 + 真机 WorkBuddy 冒烟 | CI + 真机 |
| Shell | 单实例、托盘动作、配置保存 | 真机手动清单 |
| Packaging | zip/MSI 产物、静默安装校验 | CI + 真机抽查 |

## 10. 成功标准

- [ ] Phase 0 契约文档齐全，WorkBuddy Windows 路径/热重载有实测证据。
- [ ] session golden fixtures 在 Rust 全绿（逐字节对齐）。
- [ ] Windows 10/11 可运行托盘应用，双启动有单实例保护。
- [ ] 代理行为符合第 5 节矩阵，含 `/health`、流式与取消。
- [ ] WorkBuddy 写入原子、保留 foreign 条目、空列表拒绝，真机 WorkBuddy 能实际使用新模型。
- [ ] 用量一行显示 `5 hours`、`Weekly`、`Monthly`。
- [ ] 日志与 WorkBuddy 输出中无 API key。
- [ ] portable zip 与 MSI 产出，CI 可复现。
- [ ] macOS AppKit 壳与 Swift 实现零改动。

## 11. 待确认问题

1. WorkBuddy Windows 的确切配置路径与热重载行为（Phase 0 阻断项）。
2. MSI 签名证书何时到位；在此之前发布说明必须明示未签名提示。
3. 探活并发度是否沿用 macOS 当前值，还是在 Windows 上单独压测后调整（不阻塞交付）。
