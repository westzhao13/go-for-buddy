import AppKit
import Darwin
import Foundation

@main
struct GoForBuddy {
    static func main() {
        Paths.migrateIfNeeded()

        let args = Array(CommandLine.arguments.dropFirst())
        if let command = args.first, command.hasPrefix("--") {
            let proxy = ProxyManager()
            switch command {
            case "--version":
                SensitiveData.print("Go for Buddy \(Const.version)")
                exit(0)
            case "--health":
                let result = proxy.health()
                SensitiveData.print(result.ok ? "UP \(result.detail)" : "DOWN \(result.detail)")
                exit(result.ok ? 0 : 1)
            case "--status":
                SensitiveData.print(proxy.statusText())
                exit(0)
            case "--start":
                guard WorkBuddyAdapter.isInstalled() else {
                    let text = "未安装 WorkBuddy，代理未启动；请先安装 WorkBuddy"
                    Log.write("CLI 启动代理：\(text)")
                    SensitiveData.print(text)
                    exit(1)
                }
                let text = proxy.start()
                Log.write("CLI 启动代理：\(text)")
                SensitiveData.print(text)
                if proxy.health().ok {
                    ModelWorkflow.autoWriteAfterProxyStart()
                }
                exit(proxy.health().ok ? 0 : 1)
            case "--start-legacy-bridge":
                guard WorkBuddyAdapter.isInstalled() else {
                    let text = "未安装 WorkBuddy，代理未启动；请先安装 WorkBuddy"
                    Log.write("CLI 启动旧桥：\(text)")
                    SensitiveData.print(text)
                    exit(1)
                }
                let text = proxy.startLegacyBridge()
                Log.write("CLI 启动旧桥：\(text)")
                SensitiveData.print(text)
                if proxy.health().ok {
                    ModelWorkflow.autoWriteAfterProxyStart()
                }
                exit(proxy.health().ok ? 0 : 1)
            case "--stop":
                let text = proxy.stop()
                Log.write("CLI 停止代理：\(text)")
                SensitiveData.print(text)
                exit(0)
            case "--serve":
                do {
                    let environment = ProcessInfo.processInfo.environment
                    let config = environment["GOFORBUDDY_UPSTREAM_HOST"] != nil
                        ? ProxyServer.Config.fromEnvironment()
                        : try ProxyServer.Config.active(port: UInt16(clamping: Const.port))
                    let server = ProxyServer(config: config)
                    server.onLog = { line in SensitiveData.print("[proxy] \(line)") }
                    try server.start()
                    SensitiveData.print("Go for Buddy 代理已启动：http://127.0.0.1:\(config.port)/v1")
                    RunLoop.main.run()
                } catch {
                    SensitiveData.print("代理启动失败：\(error)")
                    exit(1)
                }
            case "--providers":
                switch ConfigStore.load() {
                case .success(let list):
                    let active = ConfigStore.activeID()
                    SensitiveData.print("供应商配置：\(ConfigStore.providersPath)")
                    for profile in list {
                        let mark = profile.id == active ? "●" : "○"
                        let models = profile.customModels.map { "\($0.count) 条自定义模型" } ?? "自动发现"
                        SensitiveData.print("\(mark) \(profile.id)\t\(profile.name)\t\(profile.upstreamBaseURL)\t\(models)")
                    }
                    exit(0)
                case .failure(let error):
                    SensitiveData.print("配置错误：\(error)")
                    exit(1)
                }
            case "--models":
                exit(ModelCLI.run(modelsOnly: true, write: false))
            case "--probe":
                exit(ModelCLI.run(modelsOnly: false, write: false))
            case "--write-workbuddy":
                exit(ModelCLI.run(modelsOnly: false, write: true))
            case "--check-update":
                guard let current = AppVersion(Const.version) else {
                    SensitiveData.print("检查更新失败：当前版本号无效")
                    exit(1)
                }
                let semaphore = DispatchSemaphore(value: 0)
                var fetchResult: Result<ReleaseInfo, UpdateError> = .failure(.network("检查更新超时"))
                UpdateCheck.fetchLatest { result in
                    fetchResult = result
                    semaphore.signal()
                }
                _ = semaphore.wait(timeout: .now() + UpdateCheck.checkTimeout + 5)
                let outcome = fetchResult.flatMap { release in
                    UpdateCheck.evaluate(
                        current: current,
                        release: release,
                        arch: UpdateCheck.currentArch
                    )
                }
                switch outcome {
                case .success(.available(let plan)):
                    SensitiveData.print(
                        "当前 v\(current.description)，最新 v\(plan.release.version.description)：可升级（\(plan.asset.name)）"
                    )
                    exit(0)
                case .success(.upToDate):
                    SensitiveData.print("已是最新版本（v\(current.description)）")
                    exit(0)
                case .failure(let error):
                    SensitiveData.print("检查更新失败：\(error)")
                    exit(1)
                }
            default:
                SensitiveData.print("未知参数：\(command)")
                exit(2)
            }
        }

        let application = NSApplication.shared
        let delegate = AppDelegate()
        application.delegate = delegate
        application.run()
    }
}
