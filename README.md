# Go for Buddy

菜单栏里的 OpenAI 兼容供应商接线器。它把 OpenCode Go 套餐接到 WorkBuddy，并统一处理上游地址、鉴权、User-Agent、会话头、模型清单、探活和套餐用量显示。

> 原名 ModelBar。旧配置与日志会在首次启动时复制到 Go for Buddy 目录，旧目录保留用于回滚。

**状态：0.3.1，M2 已交付。** 配置、用量、探活、WorkBuddy 写入和内置 Swift 代理均可从菜单和 CLI 使用。

使用说明见 [docs/USAGE.md](docs/USAGE.md)。

## NON-GOALS

- 不做多供应商负载均衡或自动故障转移
- 不做账单明细页面；菜单只显示 OpenCode Go 的 5 小时、每周、每月用量百分比
- 不做聊天界面
- 不做多账号切换、订阅购买
- 不做 Windows / Linux
- 不做客户端反向适配

## 菜单

| 菜单项 | 作用 |
|---|---|
| 用量 | 显示 OpenCode Go 的 5 小时、每周、每月用量百分比 |
| 代理状态行 | 显示是否在线、本地端口、PID 和上次检测时间 |
| 启动代理 / 停止代理 | 控制 app 进程内的 Swift 代理；端口被无关进程占用时不会强杀 |
| 配置 API… | OpenCode Go 只需填写 API Key；当前版本暂时隐藏自定义 API 配置入口 |
| 拉取并测试模型 | 经本地代理拉取模型清单并并发探活 |
| 写入 WorkBuddy 配置… | 只写入本次可用模型；无可用模型时不改动现有文件 |
| 供应商 | 切换当前可用供应商；关闭自定义入口时只显示 OpenCode Go |
| 打开模型配置… | 打开 `~/.workbuddy/models.json` |
| 打开日志目录 | 打开 `~/Library/Logs/GoForBuddy/` |

配置窗口保存后会同时更新 `providers.json`、`credentials.json` 和激活项，再重启代理。

## 配置与凭据

供应商配置：`~/Library/Application Support/GoForBuddy/providers.json`

```json
{
  "version": 2,
  "providers": [
    {
      "id": "opencode-go",
      "kind": "preset",
      "name": "OpenCode Go",
      "vendor": "OpenCode Go",
      "upstreamBaseURL": "https://opencode.ai/inference/go/openai/v1",
      "injectSessionHeader": true,
      "userAgent": "opencode-go-bridge/1.0 (WorkBuddy)",
      "clientAPIKey": "bridge"
    },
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
        { "id": "model-a", "name": "模型 A", "context": 131072, "vision": true, "tools": true }
      ]
    }
  ]
}
```

真实 API Key 只保存在 `~/Library/Application Support/GoForBuddy/credentials.json`，权限为 `0600`，不会写入 `providers.json` 或 WorkBuddy 配置。

- OpenCode Go：只填 API Key，上游、User-Agent 和 `x-opencode-session` 固定。
- 自定义 API：底层实现保留，但当前版本通过 `AppFeatures.customProvidersEnabled = false` 暂时隐藏配置界面和供应商入口。
- 自定义 API 不注入 `x-opencode-session`；该请求头只用于 OpenCode Go 套餐。
- 所有供应商都通过 `http://127.0.0.1:8787/v1` 转发，WorkBuddy 中的 Key 固定为 `bridge`。
- 上游不得指向代理自身，重复供应商 id、空 Base URL 和重复模型 id 会被拒绝。

## WorkBuddy 写入

- 条目按稳定的 `providerId` 分区；旧条目会按 `vendor` 自动接管。
- 其他供应商或手写条目原样保留。
- 写入前备份，原子替换后读回校验。
- 只保留最近 5 份 `models.json.bak-*`。
- 探活没有可用模型时拒绝写入。

## 构建

只依赖 Command Line Tools：

```bash
scripts/build.sh
scripts/test.sh
open build/GoForBuddy.app
```

`build.sh` 会校验 `Const.version` 与 `scripts/Info.plist` 一致。
如果检测到旧版 `GoForBuddy` 正在运行，构建脚本会先退出旧实例，完成新包和 LaunchServices 图标注册后再用新构建重新打开。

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
$B --serve
$B --start-legacy-bridge
```

`--start` 启动当前 GoForBuddy 可执行文件的内置代理。`--start-legacy-bridge` 是暂时保留的 Python 回滚路径，已弃用。

## 路径

| 内容 | 路径 |
|---|---|
| app | `build/GoForBuddy.app` |
| 供应商配置 | `~/Library/Application Support/GoForBuddy/providers.json` |
| API Key | `~/Library/Application Support/GoForBuddy/credentials.json` |
| 探活缓存 | `~/Library/Application Support/GoForBuddy/probe-cache.json` |
| 应用日志 | `~/Library/Logs/GoForBuddy/goforbuddy.log` |
| 桥/子进程日志 | `~/Library/Logs/GoForBuddy/bridge.log` |
| WorkBuddy 配置 | `~/.workbuddy/models.json` |

## 里程碑

M0 菜单栏壳、M1 Swift 代理、M2 供应商配置/探活/WorkBuddy 写入均已交付。M3 打包分发与登录项尚未实现。
