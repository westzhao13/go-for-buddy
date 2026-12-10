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
                print("Go for Buddy \(Const.version)")
                exit(0)
            case "--health":
                let result = proxy.health()
                print(result.ok ? "UP \(result.detail)" : "DOWN \(result.detail)")
                exit(result.ok ? 0 : 1)
            case "--status":
                print(proxy.statusText())
                exit(0)
            case "--start":
                let text = proxy.start()
                Log.write("CLI 启动代理：\(text)")
                print(text)
                exit(proxy.health().ok ? 0 : 1)
            case "--start-legacy-bridge":
                let text = proxy.startLegacyBridge()
                Log.write("CLI 启动旧桥：\(text)")
                print(text)
                exit(proxy.health().ok ? 0 : 1)
            case "--stop":
                let text = proxy.stop()
                Log.write("CLI 停止代理：\(text)")
                print(text)
                exit(0)
            case "--serve":
                do {
                    let environment = ProcessInfo.processInfo.environment
                    let config = environment["GOFORBUDDY_UPSTREAM_HOST"] != nil
                        ? ProxyServer.Config.fromEnvironment()
                        : try ProxyServer.Config.active(port: UInt16(clamping: Const.port))
                    let server = ProxyServer(config: config)
                    server.onLog = { line in print("[proxy] \(line)") }
                    try server.start()
                    print("Go for Buddy 代理已启动：http://127.0.0.1:\(config.port)/v1")
                    RunLoop.main.run()
                } catch {
                    print("代理启动失败：\(error)")
                    exit(1)
                }
            case "--providers":
                switch ConfigStore.load() {
                case .success(let list):
                    let active = ConfigStore.activeID()
                    print("供应商配置：\(ConfigStore.providersPath)")
                    for profile in list {
                        let mark = profile.id == active ? "●" : "○"
                        let models = profile.customModels.map { "\($0.count) 条自定义模型" } ?? "自动发现"
                        print("\(mark) \(profile.id)\t\(profile.name)\t\(profile.upstreamBaseURL)\t\(models)")
                    }
                    exit(0)
                case .failure(let error):
                    print("配置错误：\(error)")
                    exit(1)
                }
            case "--models":
                exit(M2CLI.run(modelsOnly: true, write: false))
            case "--probe":
                exit(M2CLI.run(modelsOnly: false, write: false))
            case "--write-workbuddy":
                exit(M2CLI.run(modelsOnly: false, write: true))
            default:
                print("未知参数：\(command)")
                exit(2)
            }
        }

        let application = NSApplication.shared
        let delegate = AppDelegate()
        application.delegate = delegate
        application.run()
    }
}
