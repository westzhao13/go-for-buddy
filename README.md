# Go for Buddy

把 OpenCode Go 套餐一键接入 WorkBuddy，并统一处理上游地址、鉴权、User-Agent、会话头、模型清单、探活和套餐用量显示。

选项:

<img width="344" height="397" alt="image" src="https://github.com/user-attachments/assets/7fca435d-0d1a-407d-9800-22aca851b982" />

配置:

<img width="882" height="673" alt="image" src="https://github.com/user-attachments/assets/abbac1fc-f613-4342-a6f1-051848a67848" />


使用说明见 [docs/USAGE.md](docs/USAGE.md)。


## Bar 菜单

<img width="409" height="363" alt="image" src="https://github.com/user-attachments/assets/3b929e73-16ae-4c3e-b67f-834c8c2b0486" />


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

## 构建

```bash
scripts/build.sh
scripts/test.sh
open build/GoForBuddy.app
```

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

## 关键文件路径

| 内容 | 路径 |
|---|---|
| app | `build/GoForBuddy.app` |
| 供应商配置 | `~/Library/Application Support/GoForBuddy/providers.json` |
| API Key | `~/Library/Application Support/GoForBuddy/credentials.json` |
| 探活缓存 | `~/Library/Application Support/GoForBuddy/probe-cache.json` |
| 应用日志 | `~/Library/Logs/GoForBuddy/goforbuddy.log` |
| 桥/子进程日志 | `~/Library/Logs/GoForBuddy/bridge.log` |
| WorkBuddy 配置 | `~/.workbuddy/models.json` |
