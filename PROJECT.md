# Go for Buddy（原名 ModelBar）：菜单栏模型接线器

> 项目建议书 + 可行性研究　|　2026-12-07　|　作者：JR.Xiang（default profile）
> 状态：**M0、M1、M2 已交付**（2026-12-07 / 12-09）。8787 由内置 Swift 代理接管，旧 Python 桥保留为回滚；M3（打包分发）与登录项未做。

---

## 0. 一页结论

| 问题 | 结论 |
|---|---|
| 「填 API Key + 模型名 + Base URL 就够了吗？」 | **不够。** 这三项只是客户端的输入框，能跑起来还需要 4 项：必需请求头/UA、能力标记、模型清单生成、会话 ID 稳定性 |
| 能不能做成菜单栏小工具？ | **能。** 只用 Command Line Tools 就能编译出常驻菜单栏 app（已实测，60 KB 二进制） |
| 会不会长成 ccswitch 那样的大杂烩？ | **靠纪律，不靠自觉。** 项目第一行写死「只做接线」，其余功能一律进 NON-GOALS |
| 主要工作量在哪？ | 不在代理转发（那部分 200 行），在**供应商规则表**和**各客户端适配器** |

---

## 1. 问题的本质：三个输入框骗了你

几乎所有桌面 AI 客户端的「自定义模型」都只有三个字段：接口地址、API Key、模型名。看起来接了就能用，实际上一半以上的供应商接不进去。原因不是客户端做得糙，而是**协议层的约束没地方放**：

| # | 要素 | 客户端有没有地方填 | 缺了的后果（实测） |
|---|---|---|---|
| 1 | Base URL | ✅ | — |
| 2 | API Key | ✅ | 401 |
| 3 | 模型名 | ✅ | 404 / 400 |
| 4 | **必需请求头 / User-Agent** | ❌ 绝大多数没有 | 通用 UA 被 Cloudflare 拦（`error code: 1010`，看起来像"网络不通"）；OpenCode Go 缺 `x-opencode-session` → `400 MissingSessionID` |
| 5 | **能力标记**（工具调用 / 图片输入 / 推理） | ⚠️ 有开关但要人肉判断 | 给纯文本模型开图片输入 → 客户端直接发图，报原始 API 错误 |
| 6 | **模型清单 + 落盘位置 + 热重载** | ❌ 无模型发现 | 一个 id 一条记录，十几个模型靠手点 |
| 7 | **会话 ID 稳定性**（隐形） | ❌ | 供应商的 prompt cache / 路由失效，同一段对话反复全价计费 |

**产品的价值主张就落在这里：把 4/5/6/7 自动化，让用户只面对 1/2/3。**

---

## 2. 实测研究：OpenCode Go

测试环境：macOS 27.2.1 / arm64，凭据为本机 `~/.hermes/.env` 中的 `OPENCODE_GO_API_KEY`（有效的 Go 订阅 key）。

### 2.1 端点

| 用途 | 地址 | 备注 |
|---|---|---|
| OpenAI 兼容基址 | `https://opencode.ai/inference/go/openai/v1` | 模型元数据里给出的规范写法 |
| 同义短路径 | `https://opencode.ai/zen/go/v1` | 实测同样 200，本机 Hermes 正在用 |
| 模型清单 | `GET {base}/models` | 一次返回 36 条含完整元数据 |
| 其他原生协议 | `.../go/anthropic/v1`、`.../go/google/v1beta`、`.../go/systemone/v1` | 见 2.4 |

### 2.2 三道门，一道道过

| 测试 | 结果 | 含义 |
|---|---|---|
| 无 UA / 库默认 UA（`python-urllib`） | `403 error code: 1010`（Cloudflare 空回复） | 不是网络问题，是 UA 过滤 |
| 自定义 UA，无额外头 | `400 MissingSessionID` | 这才是真正的门槛 |
| 自定义 UA + `x-opencode-session` | **200** | 客户端最终必须发出的形态 |

结论：**UA 必须自报身份（`<client>/<version>`），会话头必须带。**

### 2.3 模型清单与可用性

- `GET /models` 返回 **36** 条：`chat` 30 条、`decision` 3 条、`embedding` 3 条
- 逐个用最小请求（`max_tokens=60` + 一个假工具）探测 **30 个 chat 模型 → 26 个可用**（200 且工具调用正常）
- 4 个不可用，原因明确且**都不是代码问题**：

| 模型 | 状态 | 原因 | 修复路径 |
|---|---|---|---|
| `muse-spark-1.2-contributor` | 403 RegionError | 地区限制 | Console › Settings › Privacy › Regions 开 Global |
| `muse-spark-1.3-contributor` | 403 RegionError | 地区限制 | 同上 |
| `beam-contributor` | 403 RegionError | 地区限制 | 同上 |
| `iceman-contributor-free` | 400 | 该模型所有上游都用请求数据训练 | 开「Allow paid endpoints that train on request data」 |

**教训：供应商列出来的模型 ≠ 你能用的模型。必须逐个探，并把失败原因翻译成"去哪个设置页开什么"。**

### 2.4 协议矩阵（决定客户端能不能用）

模型元数据里的 `recommended_api` 说明它原生走哪套协议：

| 原生协议 | 代表模型 | WorkBuddy（仅 Chat Completions）能否用 |
|---|---|---|
| `chat-completions` | deepseek-v4.1-flash、glm-5.4、kimi-k3.1-pro、mimo-v2.6-* | ✅ 直接可用 |
| `responses` | gpt-6-luna、gpt-5.6-luna、grok-4.7、subq-savant | ✅ 可用（上游做翻译，实测 200 + 工具调用正常） |
| `messages`（Anthropic） | claude-haiku-5-5、qwen3.8-max、qwen4-max、minimax-m3 | ✅ 可用（翻译后实测 200） |
| `generate-content` | gemini-4-argon | ✅ 可用（翻译后实测 200） |
| `systemone` | jev-1.14 等 decision 模型 | ❌ 不是对话模型，不该出现在客户端配置里 |
| `embeddings` | text-embedding-3-small 等 | ❌ 同上 |

关键结论：**Go 这一侧做得很厚道——所有文本模型都能从 Chat Completions 进来。但这不是通用规律，规则表必须按供应商写。**

### 2.5 额度模型（影响产品要不要做用量显示）

- Go / Go Plus / Go Teams 共享同一个月度额度池，按**模型**给不同上限（$15 ~ $100/月，Go 档）
- 三重限流：5 小时 = 月额度的 20%，每周 = 50%（周一 UTC 重置），每月按付费周期重置
- 另有免费的 contributor 模型、`decision`/`embedding` 按原价不享受折扣

> 产品判断：额度本身很复杂，**不做账单面板**；菜单只轻量显示 OpenCode Go 的 5 小时、每周、每月百分比，让用户快速判断当前是否接近限流。

---

## 3. 客户端约束：WorkBuddy

### 3.1 配置位置与格式

- 路径：`~/.workbuddy/models.json`（旧版为 `~/.codebuddy/models.json`，官方说明升级后仍兼容）
- 文件被监听，**保存后约 1 秒热重载**，不用重启 app
- 字段（按 2026-08 公开格式）：

```json
{
  "models": [
    {
      "id": "deepseek-v4.1-flash",          // 传给 API 的 model 值
      "name": "DeepSeek V4.1 Flash (Go)",   // 下拉框显示名
      "vendor": "OpenCode Go",              // 分组标识
      "apiKey": "bridge",                   // 真实 key 在本地代理上
      "url": "http://127.0.0.1:8787/v1/chat/completions",
      "supportsToolCall": true,
      "supportsImages": true
    }
  ]
}
```

### 3.2 三个硬约束

| 约束 | 影响 |
|---|---|
| 只支持 OpenAI 兼容 **Chat Completions** | Responses / Anthropic Messages 客户端不翻译，只能靠上游翻译 |
| 表单**没有自定义请求头** | 需要头的供应商必须加本地注入层 |
| **没有模型发现**，一个 id 一条记录 | "一键导入"只能靠生成配置文件 |

---

## 4. 产品定义

### 4.1 一句话

> **一个只做接线的菜单栏工具：把任意 OpenAI 兼容供应商（OpenCode Go / OpenRouter / DeepSeek / 智谱 …）接进任意挑剔的客户端（WorkBuddy 优先），用户只需要填 Base URL、Key、模型名——其余由工具算。**

### 4.2 用户旅程（3 步，不超过 30 秒）

1. 菜单栏点开 → 选供应商（内置画像，也可自定义）→ 粘贴 Key
2. 点「拉取并测试模型」→ 工具拉 `/v1/models`、逐个探活、报告哪些能用哪些锁着（带原因）
3. 选目标客户端（WorkBuddy / 通用 JSON）→ 点「写入」→ 工具生成配置并等热重载

### 4.3 三个关键设计判断

| 判断 | 理由 |
|---|---|
| **本地代理常驻，而不是直连** | 请求头 / 会话 ID / UA 只有代理能补；顺带能做探活、协议翻译 |
| **生成配置文件，而不是教用户点 UI** | 26 个模型手点一轮 15 分钟，改一次重来一遍；文件是幂等的 |
| **供应商画像是数据，不是代码** | 加一个新供应商 = 加一个 JSON 条目，不需要发版 |

### 4.4 NON-GOALS（反膨胀纪律，写进 README 第一屏）

- ❌ 不做多供应商负载均衡 / 自动故障转移
- ❌ 不做账单明细页面；只显示 OpenCode Go 的三个窗口用量百分比
- ❌ 不做聊天界面
- ❌ 不做多账号切换、订阅购买
- ❌ 不做 Windows / Linux（先把 macOS 一个平台做透）
- ❌ 不做客户端反向适配（不接管别人的 app，只写它的配置文件）

---

## 5. 架构

```
┌───────────────────────────────────────────────┐
│ NSStatusItem + NSMenu (AppKit)  ~250 行        │
│ 状态点 · 供应商选择 · 模型探活 · 写入客户端      │
└───────────────┬───────────────────────────────┘
                │ 进程内调用
┌───────────────▼───────────────────────────────┐
│ Proxy Core (Swift, Network.framework) ~600 行  │
│ · 注入头 / UA / 会话 ID（按对话哈希）           │
│ · SSE 流式直通                                  │
│ · /v1/models 透传与归一化                       │
└───────────────┬───────────────────────────────┘
                │ 读规则表
┌───────────────▼───────────────────────────────┐
│ Provider Profiles (JSON)                       │
│ base_url · auth · extra_headers · ua ·          │
│ models_path · protocol_map · quirks             │
└───────────────┬───────────────────────────────┘
                │ 适配器
┌───────────────▼───────────────────────────────┐
│ Client Adapters（每个 ~100 行）                │
│ workbuddy: 生成 models.json 并等热重载          │
│ generic-json: 输出标准化清单给任意客户端        │
└───────────────────────────────────────────────┘
```

Provider Profile 示例：

> 壳的选型：AppKit `NSStatusItem` + `NSMenu`。理由只有两条——菜单就是按钮 + 状态，AppKit 更短、没有场景生命周期要推理。**不是**因为「CLT 不能用宏」（那条是早先误读，已由 14 行探针纠正：单文件 swiftc 编 `@main` 加 `-parse-as-library` 即可，与 Xcode 无关）。

```json
{
  "id": "opencode-go",
  "name": "OpenCode Go",
  "base_url": "https://opencode.ai/inference/go/openai/v1",
  "auth": { "type": "bearer", "env": "OPENCODE_GO_API_KEY" },
  "headers": {
    "x-opencode-session": { "derive": "session-hash" },
    "User-Agent": "GoForBuddy/0.3.1"
  },
  "models_path": "/v1/models",
  "model_filter": { "type": "chat" },
  "quirks": ["region-gate", "training-consent-gate"]
}
```

---

## 6. 可行性验证（已跑通的部分）

| 验证项 | 结果 | 证据 |
|---|---|---|
| Python 注入桥 | ✅ 可用 | `~/.local/share/opencode-go-bridge/bridge.py`：`/health`、`/v1/models` 36 条、非流式 200、SSE 直通、假 key + 无会话头也 200 |
| 模型清单批量生成 | ✅ 可用 | `~/.workbuddy/models.json` 已生成 **26 条**，字段由 `/models` 元数据推导 |
| 刷新器（增量探测） | ✅ 可用且幂等 | `refresh.py`：已通过的复用缓存，新增/下线/改名/能力变化全报，内容不变不重写 |
| 菜单栏 app 能否只靠 CLT 编译 | ✅ 能 | `swiftc -O -parse-as-library` → **60,752 字节**二进制，ad-hoc 签名后 `open` 常驻 |
| 图标渲染 | ✅ 已确认 | 截图 + 像素差分：运行中绿实心圆（537 px），停桥后 8 秒内变红虚线圆（149 px），重启桥恢复绿色 |

### M0 交付状态（2026-12-07）

菜单栏壳已按里程碑 M0 落地并逐层验收，证据见 `docs/M0-验收.md`，截图在 `docs/evidence/`。实现细节与 PROJECT.md 的差异：壳用 AppKit `NSStatusItem`（原计划 MenuBarExtra），理由见第 5 节说明；增益项为命令行开关 `--start/--stop/--status/--health`，与菜单项共用同一套代码路径，便于脚本验收。

### 技术风险（M0 必须解决）

| 风险 | 说明 | 对策 |
|---|---|---|
| **单文件 swiftc 编 `@main` 需加 `-parse-as-library`** | 单文件被当隐式 `main.swift`，否则报 top-level code 错；多文件一起编不触发，与是否装 Xcode 无关（Swift 6.4.2 / CLT 实测：单文件 + flag exit 0，56,632 B；加空 dummy 双文件不加 flag 也 exit 0，56,664 B） | 构建脚本固定加 `-parse-as-library`（`scripts/build.sh` 已内含）；GUI 运行时行为需真实会话验证 |
| 常驻与开机自启 | 菜单栏 app 必须活着才有代理 | SMAppService 登录项，或 launchd |
| 签名与分发 | 未签名 app 在别人机器上会被拦 | 自用 ad-hoc；分发需 Developer ID + 公证 |
| Swift 里做 SSE 直通 | 不能缓冲，否则客户端"看起来卡住" | 用 URLSession 的 `AsyncBytes` / Network.framework 逐块转发 |

---

## 7. 里程碑

| 阶段 | 交付物 | 验收标准 |
|---|---|---|
| **M0**（1 小时） | 菜单栏壳：图标 + 菜单（启动/停止代理、打开配置、看日志） | 点开有菜单，进程常驻，CLT 可编译 → **✅ 2026-12-07 交付**，证据 `docs/M0-验收.md` |
| **M1** | Swift 原生代理替换 Python 桥 | 与 Python 桥四个验收项全部对齐（health / models / 非流式 / 流式）→ **✅ 2026-12-09 交付并切流量**：L0/L1 对拍全绿、并发与首块延迟通过，8787 已由内置代理接管，旧桥留作回滚（证据 `docs/M1-验收.md`） |
| **M2** | 供应商规则表 + 探活 + WorkBuddy 写入 | 用户从零到 WorkBuddy 里能用，≤30 秒；4 个锁着的模型能报出原因 → **✅ 2026-12-09 交付**（冷启 20.0s，26 可用/4 锁定均带原因，证据 `docs/M2-验收.md`） |
| **M3** | 打包 dmg / brew cask / 自动更新（可选） | 干净机器上装完可用 |

---

## 8. 分工

| 角色 | 任务 | 状态 |
|---|---|---|
| **JR.Xiang（default）** | 规格、供应商规则表、代理核移植、WorkBuddy 适配器、验收脚本、打包脚本 | 随时开工 |
| **Code.Assistant（code profile）** | SwiftUI 菜单栏 UI、代码评审、PR 流程 | **待授权**（不点头不动它） |
| **Write.Assistant（write profile）** | README、发布文案、落地页 | 后置，可选 |
| **Research.Assistant（research profile）** | 竞品功能清单（ccswitch / codex++）→ 反面教材喂给 NON-GOALS | 可选 |

---

## 9. 待决问题

1. ~~名字~~：已决定为 **Go for Buddy**，可执行文件和 bundle 使用 `GoForBuddy`。
2. **是否拉 code profile 参与 Swift UI**
3. **分发范围**：自用 / 开源 GitHub / brew cask

---

## 附录 A：实测记录

```
# 1) 模型清单
GET https://opencode.ai/inference/go/v1/models   → 200, 36 条

# 2) 缺会话头（模拟只填了 URL+Key+Model 的客户端）
POST {base}/chat/completions                     → 400 {"type":"MissingSessionID"}

# 3) 补头后逐模型探测（30 个 chat 模型）
deepseek-v4.1-flash   200 tools=1 2.6s
gpt-6-luna            200 tools=1 1.3s     ← 原生 responses，翻译后可用
claude-haiku-5-5      200 tools=1 1.1s     ← 原生 messages，翻译后可用
gemini-4-argon        200 tools=1 6.0s     ← 原生 generate-content
...
muse-spark-1.2/1.3    403 RegionError
beam-contributor      403 RegionError
iceman-contributor    400 需授权训练数据
→ 26/30 可用

# 4) 桥端到端（模拟 WorkBuddy：假 key、无会话头）
POST http://127.0.0.1:8787/v1/chat/completions  → 200
POST ... "stream": true                         → SSE 分块正常

# 5) 菜单栏编译（仅 CLT）
swiftc -O -parse-as-library SpikeApp.swift -o App.app/Contents/MacOS/App \
       -framework SwiftUI -framework AppKit    → 60,752 字节，open 后常驻
```

## 附录 B：现有资产

| 文件 | 作用 | 状态 |
|---|---|---|
| `~/.local/share/opencode-go-bridge/bridge.py` | 头注入代理（Python 参考实现，M1 要移植成 Swift） | 可用，非常驻 |
| `~/.local/share/opencode-go-bridge/refresh.py` | 模型清单增量刷新（幂等、带缓存与差异报告） | 可用 |
| `~/.local/share/opencode-go-bridge/probe-cache.json` | 探活结果缓存（30 条） | 可复用 |
| `~/.workbuddy/models.json` | 生成好的 26 模型配置 | 待 WorkBuddy 安装后验证 |
| `~/.hermes/cache/scratch/menubar-spike/` | 菜单栏可行性验证壳 | 临时，可弃 |

---

## 附录 C：模型清单（26 个可用，按 Go 额度）

| model id | 显示名 | 上下文 | 图片 | 工具 | Go 月额度 |
|---|---|---|---|---|---|
| `claude-haiku-5-5` | Claude Haiku 5.5 | 1.0M | ✅ | ✅ | $15 |
| `deepseek-v4-pro` | DeepSeek V4 Pro | 1.0M | — | ✅ | $15 |
| `deepseek-v4.1-flash` | DeepSeek V4.1 Flash 1017 | 1.0M | ✅ | ✅ | $100 |
| `gemini-4-argon` | Gemini 4 Argon | 1.0M | ✅ | ✅ | $15 |
| `glm-5.3` | GLM-5.3 | 1.0M | — | ✅ | $200 |
| `glm-5.3-flash` | GLM-5.3-Flash | 1.0M | ✅ | ✅ | $60 |
| `glm-5.4` | GLM-5.4 | 1.0M | ✅ | ✅ | $15 |
| `gpt-5.6-luna` | GPT-5.6 Luna | 1.1M | ✅ | ✅ | $15 |
| `gpt-6-luna` | GPT-6 Luna | 1.1M | ✅ | ✅ | $15 |
| `grok-4.7` | Grok 4.7 | 500K | ✅ | ✅ | $15 |
| `hy4` | Hy4 | 1.0M | ✅ | ✅ | $60 |
| `hy4-flash` | Hy4 flash | 1.0M | ✅ | ✅ | $100 |
| `kimi-k3` | Kimi K3 | 1.0M | ✅ | ✅ | $15 |
| `kimi-k3.1-pro` | Kimi K3.1 Pro | 1.0M | ✅ | ✅ | $60 |
| `longcat-2.5` | LongCat-2.5 | 1.0M | ✅ | ✅ | $60 |
| `mimo-v2.6-flash` | MiMo-V2.6-Flash | 1.0M | ✅ | ✅ | $60 |
| `mimo-v2.6-pro` | MiMo-V2.6-Pro | 1.0M | ✅ | ✅ | $15 |
| `minimax-m3` | MiniMax-M3 | 1.0M | ✅ | ✅ | $60 |
| `minimax-m3.1-flash` | MiniMax M3.1 Flash | 1.0M | ✅ | ✅ | $20 |
| `minimax-m4` | MiniMax M4 | 1.0M | ✅ | ✅ | $15 |
| `qwen3.7-plus` | Qwen3.7 Plus | 1.0M | ✅ | ✅ | $60 |
| `qwen3.8-flash` | Qwen3.8 Flash | 1.0M | ✅ | ✅ | $30 |
| `qwen3.8-max` | Qwen3.8 Max | 1.0M | ✅ | ✅ | $15 |
| `qwen4-max` | Qwen4 Max | 1.0M | ✅ | ✅ | $15 |
| `step-5` | Step 5 | 1.0M | ✅ | ✅ | $15 |
| `subq-savant-1.4-free` | SubQ Savant 1.4 Free | 4.2M | ✅ | ✅ | 免费/∞ |

*本文档基于 2026-12-07 的实测数据；供应商端点与模型会变，结论需随 `refresh.py` 的报告更新。*
