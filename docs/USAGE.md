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
