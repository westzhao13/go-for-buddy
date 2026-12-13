import AppKit
import Darwin
import Foundation

// Go for Buddy — menu bar model wiring utility.

enum Const {
    static let version = "0.4.2"
    static let port = Int(ProcessInfo.processInfo.environment["GOFORBUDDY_PORT"] ?? "8787") ?? 8787
    static let bridgeScript = ("~/.local/share/opencode-go-bridge/bridge.py" as NSString).expandingTildeInPath
    static let workbuddyConfig = ("~/.workbuddy/models.json" as NSString).expandingTildeInPath
    static let logDir = Paths.logDirectory
    static let appLog = logDir + "/goforbuddy.log"
    static let bridgeLog = logDir + "/bridge.log"
}

enum Log {
    static let lock = NSLock()
    static let maxBytes = 5 * 1024 * 1024

    static func ensureDir() {
        try? PrivateFile.ensureDirectory(Const.logDir)
    }

    static func open(_ path: String) -> FileHandle? {
        ensureDir()
        rotateIfNeeded(path)
        if !FileManager.default.fileExists(atPath: path) {
            FileManager.default.createFile(
                atPath: path,
                contents: nil,
                attributes: [.posixPermissions: 0o600]
            )
        }
        PrivateFile.protect(path)
        guard let handle = FileHandle(forWritingAtPath: path) else { return nil }
        handle.seekToEndOfFile()
        return handle
    }

    static func write(_ message: String) {
        let formatter = DateFormatter()
        formatter.dateFormat = "yyyy-MM-dd HH:mm:ss"
        let line = "[\(formatter.string(from: Date()))] \(SensitiveData.redact(message))\n"
        lock.lock()
        defer { lock.unlock() }
        if let handle = open(Const.appLog) {
            handle.write(line.data(using: .utf8) ?? Data())
            try? handle.close()
        }
        FileHandle.standardError.write(line.data(using: .utf8) ?? Data())
    }

    /// 就地清洗历史日志（旧版本可能写过明文）。保持 inode 不变，避免正在追加的子进程失联。
    static func scrub(_ path: String) {
        guard let data = FileManager.default.contents(atPath: path),
              let text = String(data: data, encoding: .utf8) else { return }
        let clean = SensitiveData.redact(text)
        guard clean != text else {
            PrivateFile.protect(path)
            return
        }
        guard let handle = FileHandle(forWritingAtPath: path) else { return }
        handle.truncateFile(atOffset: 0)
        handle.write(Data(clean.utf8))
        try? handle.close()
        PrivateFile.protect(path)
    }

    static func scrubExisting() {
        lock.lock()
        defer { lock.unlock() }
        for path in [Const.appLog, Const.bridgeLog, Const.appLog + ".1", Const.bridgeLog + ".1"] {
            scrub(path)
        }
    }

    private static func rotateIfNeeded(_ path: String) {
        let fm = FileManager.default
        guard let attributes = try? fm.attributesOfItem(atPath: path),
              let size = attributes[.size] as? NSNumber,
              size.intValue >= maxBytes else { return }
        let rotated = path + ".1"
        try? fm.removeItem(atPath: rotated)
        try? fm.moveItem(atPath: path, toPath: rotated)
        PrivateFile.protect(rotated)
    }
}

final class ProxyManager {
    private var child: Process?

    static func sanitizedEnvironment(
        _ environment: [String: String],
        legacyBridge: Bool = false
    ) -> [String: String] {
        var allowed = Set([
            "HOME", "PATH", "TMPDIR", "USER", "LOGNAME", "SHELL", "LANG", "LC_ALL",
            "SSL_CERT_FILE", "SSL_CERT_DIR",
            "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY",
            "http_proxy", "https_proxy", "all_proxy", "no_proxy",
            "GOFORBUDDY_PORT", "GOFORBUDDY_UPSTREAM_SCHEME",
            "GOFORBUDDY_UPSTREAM_HOST", "GOFORBUDDY_UPSTREAM_PORT",
            "GOFORBUDDY_UPSTREAM_BASE",
        ])
        if legacyBridge {
            allowed.formUnion(["PORT", "BIND", "BRIDGE_UA"])
        }
        var clean = environment.filter { allowed.contains($0.key) }
        if legacyBridge, let key = environment["OPENCODE_GO_API_KEY"] {
            clean["OPENCODE_GO_API_KEY"] = key
        }
        return clean
    }

    var healthURL: URL {
        URL(string: "http://127.0.0.1:\(Const.port)/health")!
    }

    func health(timeout: TimeInterval = 2) -> (ok: Bool, detail: String) {
        var request = URLRequest(url: healthURL)
        request.httpMethod = "GET"
        request.timeoutInterval = timeout
        let semaphore = DispatchSemaphore(value: 0)
        let result = LockedBox<(ok: Bool, detail: String)>((false, "无响应"))
        URLSession.shared.dataTask(with: request) { _, response, error in
            defer { semaphore.signal() }
            if let error = error {
                result.withLock { $0 = (false, error.localizedDescription) }
            } else if let http = response as? HTTPURLResponse {
                result.withLock {
                    $0 = (http.statusCode == 200, http.statusCode == 200 ? "HTTP 200" : "HTTP \(http.statusCode)")
                }
            }
        }.resume()
        if semaphore.wait(timeout: .now() + timeout + 1) == .timedOut {
            return (false, "请求超时")
        }
        return result.withLock { $0 }
    }

    func listeningPID() -> Int32? {
        let task = Process()
        task.executableURL = URL(fileURLWithPath: "/usr/sbin/lsof")
        task.arguments = ["-nP", "-iTCP:\(Const.port)", "-sTCP:LISTEN", "-t"]
        let pipe = Pipe()
        task.standardOutput = pipe
        task.standardError = Pipe()
        do { try task.run() } catch { return nil }
        task.waitUntilExit()
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        guard let text = String(data: data, encoding: .utf8) else { return nil }
        for line in text.split(separator: "\n") {
            if let pid = Int32(line.trimmingCharacters(in: .whitespaces)) { return pid }
        }
        return nil
    }

    func processCommand(pid: Int32) -> String {
        let task = Process()
        task.executableURL = URL(fileURLWithPath: "/bin/ps")
        task.arguments = ["-o", "command=", "-p", "\(pid)"]
        let pipe = Pipe()
        task.standardOutput = pipe
        task.standardError = Pipe()
        do { try task.run() } catch { return "未知进程" }
        task.waitUntilExit()
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        let text = String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines)
        return text?.isEmpty == false ? text! : "未知进程"
    }

    private func isManagedProcess(_ command: String) -> Bool {
        command.contains("GoForBuddy") || command.contains("bridge.py")
    }

    func start() -> String {
        if health().ok { return "已在运行（127.0.0.1:\(Const.port)）" }
        if let pid = listeningPID() {
            let command = processCommand(pid: pid)
            return "端口 \(Const.port) 被 \(command)（PID \(pid)）占用，未启动"
        }

        let executable = Bundle.main.executablePath ?? CommandLine.arguments[0]
        let task = Process()
        task.executableURL = URL(fileURLWithPath: executable)
        task.arguments = ["--serve"]
        _ = CredentialStore.importLegacyIfNeeded()
        Log.scrubExisting()
        let handle = Log.open(Const.bridgeLog)
        task.standardOutput = handle
        task.standardError = handle
        task.environment = Self.sanitizedEnvironment(ProcessInfo.processInfo.environment)
        do {
            try task.run()
        } catch {
            return "启动失败：\(error.localizedDescription)"
        }
        child = task
        for _ in 0..<40 {
            Thread.sleep(forTimeInterval: 0.2)
            if health(timeout: 0.5).ok {
                return "已启动（PID \(task.processIdentifier)，端口 \(Const.port)）"
            }
            if !task.isRunning { break }
        }
        return task.isRunning
            ? "进程已起（PID \(task.processIdentifier)），但 /health 未通过"
            : "进程启动后立即退出，看 \(Const.bridgeLog)"
    }

    func startLegacyBridge() -> String {
        if health().ok { return "已在运行（127.0.0.1:\(Const.port)）" }
        if let pid = listeningPID() {
            return "端口 \(Const.port) 被 \(processCommand(pid: pid))（PID \(pid)）占用，未启动旧桥"
        }
        guard FileManager.default.fileExists(atPath: Const.bridgeScript) else {
            return "找不到旧桥脚本：\(Const.bridgeScript)"
        }
        let task = Process()
        task.executableURL = URL(fileURLWithPath: "/usr/bin/env")
        task.arguments = ["python3", Const.bridgeScript]
        Log.scrubExisting()
        let handle = Log.open(Const.bridgeLog)
        task.standardOutput = handle
        task.standardError = handle
        task.environment = Self.sanitizedEnvironment(
            ProcessInfo.processInfo.environment,
            legacyBridge: true
        )
        do { try task.run() } catch { return "旧桥启动失败：\(error.localizedDescription)" }
        child = task
        for _ in 0..<30 {
            Thread.sleep(forTimeInterval: 0.2)
            if health(timeout: 0.5).ok {
                return "旧桥已启动（PID \(task.processIdentifier)）；此路径已弃用"
            }
            if !task.isRunning { break }
        }
        return "旧桥未通过 /health，看 \(Const.bridgeLog)"
    }

    func stop() -> String {
        if let task = child, task.isRunning {
            let pid = task.processIdentifier
            task.terminate()
            Thread.sleep(forTimeInterval: 0.4)
            child = nil
            return "已停止本进程启动的代理（PID \(pid)）"
        }
        guard let pid = listeningPID() else { return "本来就没在运行" }
        let command = processCommand(pid: pid)
        guard isManagedProcess(command) else {
            return "端口 \(Const.port) 被 \(command)（PID \(pid)）占用；不是 Go for Buddy，未停止"
        }
        kill(pid, SIGTERM)
        Thread.sleep(forTimeInterval: 0.5)
        return listeningPID() == nil
            ? "已停止外部 Go for Buddy 进程（PID \(pid)）"
            : "SIGTERM 未生效，PID \(pid) 仍在监听"
    }

    func statusText() -> String {
        let health = health()
        guard health.ok else { return "未运行（\(health.detail)）" }
        let pid = listeningPID().map { " · PID \($0)" } ?? ""
        return "运行中 · 127.0.0.1:\(Const.port)\(pid)"
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate {
    static let autoWriteKey = "autoWriteWorkBuddyConfig"

    private var statusItem: NSStatusItem!
    private var usageItem: NSMenuItem!
    private var statusLine: NSMenuItem!
    private var startItem: NSMenuItem!
    private var stopItem: NSMenuItem!
    private var probeItem: NSMenuItem!
    private var manualWriteItem: NSMenuItem!
    private var restoreItem: NSMenuItem!
    private var autoWriteItem: NSMenuItem!
    private var updateItem: NSMenuItem!
    private var updateState: UpdateMenuState = .idle
    private var updatePlan: UpdatePlan?
    private var updateInFlight = false
    private var promptingUpdate = false
    private var updateTimer: Timer?
    private var lastHealthOK: Bool?
    private var busy = false
    private var timer: Timer?
    private let proxy = ProxyManager()
    private let serverLock = NSLock()
    private let operationLock = NSLock()
    private var server: ProxyServer?
    private var refreshing = false
    private var lastCheck: Date?
    private var usageSnapshot: GoUsageSnapshot?
    private var usageError: GoUsageError?
    private var usageRefreshing = false
    private var lastUsageAttempt: Date?
    private var hud: NSPanel?
    private var configWindow: ConfigWindowController?

    private var autoWriteEnabled: Bool {
        get {
            let defaults = UserDefaults.standard
            return defaults.object(forKey: AppDelegate.autoWriteKey) == nil
                ? true
                : defaults.bool(forKey: AppDelegate.autoWriteKey)
        }
        set {
            UserDefaults.standard.set(newValue, forKey: AppDelegate.autoWriteKey)
        }
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.setActivationPolicy(.accessory)
        if let icon = Self.applicationIcon() {
            NSApp.applicationIconImage = icon
        }
        // 历史日志可能有旧版本写入的明文，启动时后台清洗一次，不阻塞菜单出现。
        DispatchQueue.global(qos: .utility).async { Log.scrubExisting() }
        if CredentialStore.importLegacyIfNeeded() {
            Log.write("已从环境或 ~/.hermes/.env 导入 OpenCode Go API Key")
        }
        buildMenu()
        Log.write("Go for Buddy 启动 \(Const.version)")
        refresh()

        DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + 0.8) { [weak self] in
            guard let self = self else { return }
            let result = self.startServer()
            Log.write("自动启动代理：\(result)")
            let healthy = self.proxy.health(timeout: 1).ok
            DispatchQueue.main.async {
                self.refresh()
                if healthy {
                    self.autoWriteIfNeeded()
                }
            }
        }

        let timer = Timer(timeInterval: 5, repeats: true) { [weak self] _ in self?.refresh() }
        timer.tolerance = 1
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer

        refreshUsage(force: true)
        let usageTimer = Timer(timeInterval: 300, repeats: true) { [weak self] _ in
            self?.refreshUsage(force: true)
        }
        usageTimer.tolerance = 30
        RunLoop.main.add(usageTimer, forMode: .common)

        DispatchQueue.main.asyncAfter(deadline: .now() + 20) { [weak self] in
            self?.checkForUpdates(manual: false)
        }
        let updateTimer = Timer(timeInterval: 12 * 3600, repeats: true) { [weak self] _ in
            self?.checkForUpdates(manual: false)
        }
        updateTimer.tolerance = 300
        RunLoop.main.add(updateTimer, forMode: .common)
        self.updateTimer = updateTimer
    }

    private func buildMenu() {
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        statusItem.button?.image = statusIcon()
        statusItem.button?.imagePosition = .imageOnly
        statusItem.button?.appearsDisabled = true
        statusItem.button?.toolTip = "Go for Buddy · 检测中"
        installMenu()
    }

    private func installMenu() {
        guard let statusItem = statusItem else { return }
        let menu = NSMenu()
        menu.autoenablesItems = false
        menu.delegate = self

        usageItem = disabledItem("用量")
        menu.addItem(usageItem)
        applyUsage()
        menu.addItem(.separator())

        statusLine = disabledItem("代理：检测中…")
        menu.addItem(statusLine)

        startItem = NSMenuItem(title: "启动代理", action: #selector(startProxy), keyEquivalent: "s")
        startItem.target = self
        startItem.isEnabled = !(lastHealthOK ?? false)
        menu.addItem(startItem)

        stopItem = NSMenuItem(title: "停止代理", action: #selector(stopProxy), keyEquivalent: "")
        stopItem.target = self
        stopItem.isEnabled = lastHealthOK ?? false
        menu.addItem(stopItem)

        probeItem = NSMenuItem(title: "拉取并测试模型", action: #selector(runProbe), keyEquivalent: "t")
        probeItem.target = self
        probeItem.isEnabled = !busy
        menu.addItem(probeItem)

        let configItem = NSMenuItem(title: "配置管理", action: nil, keyEquivalent: "")
        let configMenu = NSMenu()
        configMenu.autoenablesItems = false
        manualWriteItem = NSMenuItem(
            title: "手动写入 WorkBuddy 配置…",
            action: #selector(writeWorkBuddy),
            keyEquivalent: ""
        )
        manualWriteItem.target = self
        manualWriteItem.isEnabled = !busy
        configMenu.addItem(manualWriteItem)

        restoreItem = NSMenuItem(
            title: "还原（移除 Go 模型）…",
            action: #selector(removeWorkBuddyEntries),
            keyEquivalent: ""
        )
        restoreItem.target = self
        configMenu.addItem(restoreItem)

        configMenu.addItem(.separator())
        autoWriteItem = NSMenuItem(
            title: "启动后自动写入",
            action: #selector(toggleAutoWrite),
            keyEquivalent: ""
        )
        autoWriteItem.target = self
        configMenu.addItem(autoWriteItem)
        configItem.submenu = configMenu
        menu.addItem(configItem)
        updateConfigManagementItems()

        let configAPI = NSMenuItem(title: "配置 API…", action: #selector(configureAPI), keyEquivalent: ",")
        configAPI.target = self
        menu.addItem(configAPI)

        let providerItem = NSMenuItem(title: "供应商", action: nil, keyEquivalent: "")
        let providerMenu = NSMenu()
        let activeResult = ConfigStore.active()
        switch ConfigStore.load() {
        case .success(let profiles):
            let activeID: String?
            if case .success(let active) = activeResult {
                activeID = active.id
            } else {
                activeID = nil
            }
            let visibleProfiles = AppFeatures.visibleProviders(profiles)
            for profile in visibleProfiles {
                let item = NSMenuItem(title: profile.name, action: #selector(selectProvider(_:)), keyEquivalent: "")
                item.target = self
                item.representedObject = profile.id
                item.state = profile.id == activeID ? .on : .off
                providerMenu.addItem(item)
            }
            if visibleProfiles.isEmpty {
                providerMenu.addItem(disabledItem("尚无可用供应商，请先配置 API"))
            }
            if case .failure(let error) = activeResult {
                let activeError = NSMenuItem(title: "激活项错误：\(error)", action: nil, keyEquivalent: "")
                activeError.isEnabled = false
                providerMenu.addItem(activeError)
            }
        case .failure(let error):
            let broken = NSMenuItem(title: "配置错误：\(error)", action: nil, keyEquivalent: "")
            broken.isEnabled = false
            providerMenu.addItem(broken)
        }
        if AppFeatures.customProvidersEnabled {
            providerMenu.addItem(.separator())
            let openProviders = NSMenuItem(
                title: "打开供应商配置（不含密钥）…",
                action: #selector(openProviders),
                keyEquivalent: ""
            )
            openProviders.target = self
            providerMenu.addItem(openProviders)
        }
        providerItem.submenu = providerMenu
        menu.addItem(providerItem)

        menu.addItem(.separator())
        let openConfig = NSMenuItem(title: "打开模型配置…", action: #selector(openConfig), keyEquivalent: "")
        openConfig.target = self
        menu.addItem(openConfig)
        let logs = NSMenuItem(title: "打开日志目录", action: #selector(openLogs), keyEquivalent: "")
        logs.target = self
        menu.addItem(logs)

        menu.addItem(.separator())
        updateItem = NSMenuItem(
            title: updateState.title,
            action: #selector(checkOrInstallUpdate),
            keyEquivalent: ""
        )
        updateItem.target = self
        updateItem.isEnabled = updateState.isEnabled
        menu.addItem(updateItem)
        let about = NSMenuItem(title: "Go for Buddy \(Const.version)", action: nil, keyEquivalent: "")
        about.isEnabled = false
        menu.addItem(about)
        let quit = NSMenuItem(title: "退出", action: #selector(quit), keyEquivalent: "q")
        quit.target = self
        menu.addItem(quit)

        statusItem.menu = menu
    }

    private func statusIcon() -> NSImage? {
        Self.makeStatusIcon()
    }

    /// 菜单栏专用 16pt 品牌飘带（与 App 图标同源），绿色在明暗两种菜单栏上都可读。
    static func makeStatusIcon() -> NSImage? {
        if let path = Bundle.main.path(forResource: "MenuBarGlyph", ofType: "png"),
           let image = NSImage(contentsOfFile: path) {
            image.size = NSSize(width: 16, height: 16)
            image.isTemplate = false
            image.accessibilityDescription = "Go for Buddy"
            return image
        }
        return makeFallbackStatusIcon()
    }

    /// 资源缺失时的兜底：同色系简化 mark，保证菜单栏不会消失。
    private static func makeFallbackStatusIcon() -> NSImage? {
        let size = NSSize(width: 16, height: 16)
        let image = NSImage(size: size, flipped: false) { rect in
            let inset: CGFloat = 1.5
            let body = NSRect(
                x: inset,
                y: inset,
                width: rect.width - inset * 2,
                height: rect.height - inset * 2
            )
            NSColor(srgbRed: 14 / 255, green: 207 / 255, blue: 111 / 255, alpha: 1).setFill()
            NSBezierPath(roundedRect: body, xRadius: 3.5, yRadius: 3.5).fill()

            // 挖空的播放三角保留“Go”语义。
            let triangle = NSBezierPath()
            triangle.move(to: NSPoint(x: rect.midX - 2.5, y: rect.midY - 3.5))
            triangle.line(to: NSPoint(x: rect.midX - 2.5, y: rect.midY + 3.5))
            triangle.line(to: NSPoint(x: rect.midX + 4, y: rect.midY))
            triangle.close()
            NSGraphicsContext.saveGraphicsState()
            NSGraphicsContext.current?.compositingOperation = .destinationOut
            NSColor.black.setFill()
            triangle.fill()
            NSGraphicsContext.restoreGraphicsState()
            return true
        }
        image.accessibilityDescription = "Go for Buddy"
        image.isTemplate = false
        return image
    }

    private static func applicationIcon() -> NSImage? {
        guard let path = Bundle.main.path(forResource: "GoForBuddy", ofType: "icns") else {
            return nil
        }
        return NSImage(contentsOfFile: path)
    }

    private func disabledItem(_ title: String) -> NSMenuItem {
        let item = NSMenuItem(title: title, action: nil, keyEquivalent: "")
        item.isEnabled = false
        return item
    }

    func menuWillOpen(_ menu: NSMenu) {
        guard menu === statusItem.menu else { return }
        refreshUsage(force: false)
        updateConfigManagementItems()
    }

    private func refreshUsage(force: Bool) {
        if usageRefreshing { return }
        if !force, let last = lastUsageAttempt, Date().timeIntervalSince(last) < 30 {
            return
        }

        let profile: ProviderProfile
        switch ConfigStore.active() {
        case .success(let active):
            profile = active
        case .failure(let error):
            usageError = .unsupportedProvider
            Log.write("用量刷新跳过：\(error)")
            applyUsage()
            return
        }

        guard profile.kind == .preset, profile.id == ProviderProfile.opencodeGo.id else {
            usageSnapshot = nil
            usageError = .unsupportedProvider
            applyUsage()
            return
        }
        guard let key = CredentialStore.key(for: profile.id),
              !key.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            usageSnapshot = nil
            usageError = .missingKey
            applyUsage()
            return
        }

        usageRefreshing = true
        lastUsageAttempt = Date()
        GoUsageClient.fetch(apiKey: key) { [weak self] result in
            DispatchQueue.main.async {
                guard let self = self else { return }
                self.usageRefreshing = false
                switch result {
                case .success(let snapshot):
                    self.usageSnapshot = snapshot
                    self.usageError = nil
                case .failure(let error):
                    self.usageError = error
                    Log.write("用量刷新失败：\(error)")
                }
                self.applyUsage()
            }
        }
    }

    private func applyUsage() {
        guard usageItem != nil else { return }
        let rolling = usageSnapshot?.rolling.percentText ?? "--"
        let weekly = usageSnapshot?.weekly.percentText ?? "--"
        let monthly = usageSnapshot?.monthly.percentText ?? "--"
        usageItem.title = "用量   5 hours \(rolling)   Weekly \(weekly)   Monthly \(monthly)"

        var details: [String] = []
        if let snapshot = usageSnapshot {
            details.append("更新于 \(Self.timeText(snapshot.fetchedAt))")
        }
        if let error = usageError?.description {
            details.append(error)
        }
        usageItem.toolTip = details.isEmpty ? "OpenCode Go 当前套餐用量" : details.joined(separator: "\n")
    }

    func refresh() {
        if refreshing { return }
        refreshing = true
        DispatchQueue.global(qos: .utility).async { [weak self] in
            guard let self = self else { return }
            let health = self.proxy.health()
            let pid = self.proxy.listeningPID()
            let config = ConfigStore.active()
            let workBuddyInstalled = WorkBuddyAdapter.isInstalled()
            DispatchQueue.main.async {
                self.apply(
                    health: health,
                    pid: pid,
                    config: config,
                    workBuddyInstalled: workBuddyInstalled
                )
                self.refreshing = false
            }
        }
    }

    private func apply(health: (ok: Bool, detail: String),
                       pid: Int32?,
                       config: Result<ProviderProfile, ConfigError>,
                       workBuddyInstalled: Bool) {
        if busy { return }
        lastCheck = Date()
        let stamp = AppDelegate.timeText(lastCheck)
        var error: String?
        if case .failure(let failure) = config {
            error = failure.description
        }

        statusItem.button?.appearsDisabled = !(health.ok && error == nil)
        if let error = error {
            statusItem.button?.toolTip = "Go for Buddy · 配置错误 · \(stamp)"
            statusLine.title = "配置错误：\(error)"
        } else {
            statusItem.button?.toolTip = health.ok
                ? "Go for Buddy · 运行中（127.0.0.1:\(Const.port)）· \(stamp) 检测"
                : workBuddyInstalled
                    ? "Go for Buddy · 未运行（\(health.detail)）· \(stamp) 检测"
                    : "Go for Buddy · 未安装 WorkBuddy · \(stamp) 检测"
            let pidText = pid.map { " · PID \($0)" } ?? ""
            statusLine.title = health.ok
                ? "代理：运行中 · 127.0.0.1:\(Const.port)\(pidText) · \(stamp)"
                : workBuddyInstalled
                    ? "代理：未运行（\(health.detail)）· \(stamp)"
                    : "代理：未启动（未安装 WorkBuddy）· \(stamp)"
        }
        lastHealthOK = health.ok
        startItem.isEnabled = !health.ok
        stopItem.isEnabled = health.ok
    }

    static func timeText(_ date: Date?) -> String {
        guard let date = date else { return "--:--:--" }
        let formatter = DateFormatter()
        formatter.dateFormat = "HH:mm:ss"
        return formatter.string(from: date)
    }

    private func perform(_ label: String, _ work: @escaping () -> String) {
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            let result = work()
            Log.write("\(label)：\(result)")
            DispatchQueue.main.async { self?.refresh() }
        }
    }

    @objc private func startProxy() {
        guard WorkBuddyAdapter.isInstalled() else {
            presentWorkBuddyMissingAlert()
            return
        }
        perform("启动代理") {
            let result = self.startServer()
            DispatchQueue.main.async { self.autoWriteIfNeeded() }
            return result
        }
    }

    /// 代理可用即写入（无论是谁启动的代理）；开关关闭或 WorkBuddy 未装时跳过。
    private func autoWriteIfNeeded(proxyHealthy: Bool? = nil) {
        guard proxyHealthy ?? proxy.health(timeout: 1).ok else { return }
        guard autoWriteEnabled, WorkBuddyAdapter.isInstalled() else { return }
        runModelWorkflow(write: true, automatic: true)
    }

    private func presentWorkBuddyMissingAlert() {
        let alert = NSAlert()
        alert.messageText = "未检测到 WorkBuddy"
        alert.informativeText = "请先安装 WorkBuddy，再启动代理。"
        alert.alertStyle = .warning
        alert.addButton(withTitle: "好")
        alert.runModal()
        Log.write("启动代理被拒绝：未安装 WorkBuddy")
    }
    @objc private func stopProxy() { perform("停止代理") { self.stopServer() } }

    private func currentServer() -> ProxyServer? {
        serverLock.lock()
        defer { serverLock.unlock() }
        return server
    }

    private func replaceServer(_ newValue: ProxyServer?) {
        serverLock.lock()
        server = newValue
        serverLock.unlock()
    }

    private func startServer() -> String {
        operationLock.lock()
        defer { operationLock.unlock() }

        guard WorkBuddyAdapter.isInstalled() else {
            return "未安装 WorkBuddy，代理未启动"
        }
        if let server = currentServer(), server.isRunning {
            return "已在运行（内置代理）"
        }
        if proxy.health(timeout: 1).ok {
            let pid = proxy.listeningPID().map(String.init) ?? "未知"
            let command = proxy.listeningPID().map { proxy.processCommand(pid: $0) } ?? "未知进程"
            return "端口已由 \(command)（PID \(pid)）占用"
        }
        if let pid = proxy.listeningPID() {
            return "端口 \(Const.port) 被 \(proxy.processCommand(pid: pid))（PID \(pid)）占用，未启动"
        }

        let config: ProxyServer.Config
        do {
            config = try ProxyServer.Config.active(port: UInt16(clamping: Const.port))
        } catch {
            return "启动失败：\(error)"
        }

        let next = ProxyServer(config: config)
        next.onLog = { line in Log.write("[proxy] \(line)") }
        replaceServer(next)
        do {
            try next.start()
        } catch {
            replaceServer(nil)
            return "启动失败：\(error)"
        }
        for _ in 0..<40 {
            Thread.sleep(forTimeInterval: 0.2)
            if proxy.health(timeout: 0.5).ok {
                return "已启动（内置 Swift 代理，端口 \(Const.port)）"
            }
        }
        next.stop()
        replaceServer(nil)
        return "内置代理已起，但 /health 未通过"
    }

    private func stopServer() -> String {
        operationLock.lock()
        defer { operationLock.unlock() }

        if let server = currentServer() {
            server.stop()
            replaceServer(nil)
            return "已停止内置代理"
        }
        return proxy.stop()
    }

    private func restartServer() -> String {
        _ = stopServer()
        return startServer()
    }

    // MARK: - 模型探活与 WorkBuddy 写入

    @objc private func configureAPI() {
        if configWindow == nil {
            let controller = ConfigWindowController()
            controller.onApply = { [weak self] _ in
                guard let self = self else { return (false, "应用已退出") }
                let restart = self.restartServer()
                self.installMenu()
                self.refresh()
                self.refreshUsage(force: true)
                let ok = self.proxy.health(timeout: 1).ok
                if ok {
                    self.autoWriteIfNeeded(proxyHealthy: true)
                }
                return (ok, ok ? "✓ 已保存并重启代理" : "✕ \(restart)")
            }
            configWindow = controller
        }
        configWindow?.showWindow()
    }

    @objc private func selectProvider(_ sender: NSMenuItem) {
        guard let id = sender.representedObject as? String else { return }
        let title = sender.title
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            guard let self = self else { return }
            do {
                try ConfigStore.setActive(id: id)
                let restart = self.restartServer()
                Log.write("切换供应商：\(id)；\(restart)")
                let healthy = self.proxy.health(timeout: 1).ok
                DispatchQueue.main.async {
                    self.installMenu()
                    self.showHUDMessage("✓ 已切换到 \(title) 并重启代理", ok: true)
                    self.refresh()
                    self.refreshUsage(force: true)
                    if healthy {
                        self.autoWriteIfNeeded(proxyHealthy: true)
                    }
                }
            } catch {
                DispatchQueue.main.async {
                    self.showHUDMessage("✕ 切换失败：\(error)", ok: false)
                }
            }
        }
    }

    @objc private func openProviders() {
        _ = ConfigStore.load()
        NSWorkspace.shared.open(URL(fileURLWithPath: ConfigStore.providersPath))
    }

    @objc private func runProbe() { runModelWorkflow(write: false) }
    @objc private func writeWorkBuddy() { runModelWorkflow(write: true) }

    private func setBusy(_ flag: Bool) {
        busy = flag
        probeItem.isEnabled = !flag
        manualWriteItem.isEnabled = !flag
        if flag { statusLine.title = "拉取模型中…" }
    }

    private func runModelWorkflow(write: Bool, automatic: Bool = false) {
        guard !busy else { return }
        if updateInFlight {
            if !automatic {
                showHUDMessage("正在执行更新，请稍后再试", ok: false)
            }
            return
        }
        setBusy(true)
        if automatic {
            statusLine.title = "自动写入模型配置…"
        }
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            guard let self = self else { return }
            var message = ""
            var ok = false
            do {
                let outcome = try ModelWorkflow.run(write: write) { done, total in
                    DispatchQueue.main.async { self.statusLine.title = "测试模型 \(done)/\(total)…" }
                }

                if write {
                    guard let report = outcome.writeReport else {
                        throw WorkBuddyError.noAvailableModels
                    }
                    let backup = report.backupPath.map { URL(fileURLWithPath: $0).lastPathComponent } ?? "无"
                    message = automatic
                        ? "✓ 自动写入 \(report.written) 条，保留其他供应商 \(report.preserved) 条"
                        : "✓ 已写入 \(report.written) 条，保留其他供应商 \(report.preserved) 条 · 备份 \(backup)"
                    ok = true
                } else {
                    message = outcome.lockedModels.isEmpty
                        ? "✓ 测试完成：\(outcome.availableModels.count) 个可用"
                        : "✓ 测试完成：\(outcome.availableModels.count) 可用 / \(outcome.lockedModels.count) 锁定（原因见日志）"
                    ok = true
                }
            } catch {
                message = (automatic ? "✕ 自动写入失败：" : "✕ 操作失败：") + "\(error)"
                Log.write("模型工作流失败：\(error)")
            }
            DispatchQueue.main.async {
                self.setBusy(false)
                self.showHUDMessage(message, ok: ok)
                self.refresh()
            }
        }
    }

    @objc private func removeWorkBuddyEntries() {
        guard !busy else { return }
        if updateInFlight {
            showHUDMessage("正在执行更新，请稍后再试", ok: false)
            return
        }
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            guard let self = self else { return }
            do {
                let removed = try WorkBuddyAdapter.restoreByRemovingManagedEntries()
                Log.write("WorkBuddy 还原：移除 \(removed) 条 Go 模型，其他供应商保留")
                DispatchQueue.main.async {
                    self.showHUDMessage("✓ 已移除 \(removed) 条 Go 模型 · 其他供应商保留", ok: true)
                    self.refresh()
                }
            } catch {
                Log.write("WorkBuddy 还原失败：\(error)")
                DispatchQueue.main.async {
                    self.showHUDMessage("✕ 还原失败：\(error)", ok: false)
                }
            }
        }
    }

    @objc private func toggleAutoWrite() {
        autoWriteEnabled.toggle()
        updateConfigManagementItems()
        Log.write("启动后自动写入：\(autoWriteEnabled ? "开" : "关")")
    }

    private func updateConfigManagementItems() {
        guard manualWriteItem != nil, restoreItem != nil, autoWriteItem != nil else { return }
        restoreItem.isEnabled = WorkBuddyAdapter.hasManagedEntries()
        autoWriteItem.state = autoWriteEnabled ? .on : .off
    }

    private func showHUDMessage(_ message: String, ok: Bool) {
        hud?.close()
        let width: CGFloat = 440
        let height: CGFloat = 48
        let panel = NSPanel(
            contentRect: NSRect(x: 0, y: 0, width: width, height: height),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.level = .statusBar
        panel.ignoresMouseEvents = true

        let effect = NSVisualEffectView(frame: NSRect(x: 0, y: 0, width: width, height: height))
        effect.material = .hudWindow
        effect.blendingMode = .behindWindow
        effect.state = .active
        effect.wantsLayer = true
        effect.layer?.cornerRadius = 10
        effect.layer?.masksToBounds = true

        let label = NSTextField(labelWithString: message)
        label.frame = NSRect(x: 14, y: 14, width: width - 92, height: 20)
        label.font = .systemFont(ofSize: 12.5, weight: .medium)
        label.textColor = ok ? .systemGreen : .systemRed
        label.lineBreakMode = .byTruncatingTail
        effect.addSubview(label)

        let time = NSTextField(labelWithString: AppDelegate.timeText(Date()))
        time.frame = NSRect(x: width - 74, y: 14, width: 60, height: 20)
        time.font = .monospacedDigitSystemFont(ofSize: 11.5, weight: .regular)
        time.textColor = .secondaryLabelColor
        time.alignment = .right
        effect.addSubview(time)
        panel.contentView = effect

        if let button = statusItem.button, let window = button.window {
            let onScreen = window.convertToScreen(button.convert(button.bounds, to: nil))
            let maxX = (NSScreen.main?.visibleFrame.maxX ?? 1440) - width - 12
            let x = min(max(onScreen.midX - width / 2, 12), maxX)
            panel.setFrameOrigin(NSPoint(x: x, y: onScreen.minY - height - 8))
        }
        panel.alphaValue = 0
        panel.orderFrontRegardless()
        NSAnimationContext.runAnimationGroup { context in
            context.duration = 0.15
            panel.animator().alphaValue = 1
        }
        hud = panel

        DispatchQueue.main.asyncAfter(deadline: .now() + 2.8) { [weak self, weak panel] in
            guard let panel = panel else { return }
            NSAnimationContext.runAnimationGroup({ context in
                context.duration = 0.25
                panel.animator().alphaValue = 0
            }, completionHandler: {
                panel.close()
                if self?.hud === panel { self?.hud = nil }
            })
        }
    }

    @objc private func openConfig() {
        if FileManager.default.fileExists(atPath: Const.workbuddyConfig) {
            NSWorkspace.shared.open(URL(fileURLWithPath: Const.workbuddyConfig))
        } else {
            let dir = ("~/.workbuddy" as NSString).expandingTildeInPath
            NSWorkspace.shared.open(URL(fileURLWithPath: dir))
        }
    }

    @objc private func openLogs() {
        Log.ensureDir()
        NSWorkspace.shared.open(URL(fileURLWithPath: Const.logDir))
    }

    private func applyUpdateState(_ state: UpdateMenuState) {
        updateState = state
        updateItem?.title = state.title
        updateItem?.isEnabled = state.isEnabled
    }

    @objc private func checkOrInstallUpdate() {
        guard !updateInFlight, !promptingUpdate else { return }
        if let plan = updatePlan {
            confirmAndInstall(plan)
            return
        }
        checkForUpdates(manual: true)
    }

    private func checkForUpdates(manual: Bool) {
        guard !updateInFlight, !promptingUpdate else { return }
        guard let current = AppVersion(Const.version) else {
            Log.write("检查更新失败：当前版本号无效（\(Const.version)）")
            if manual {
                showHUDMessage("✕ 检查更新失败：当前版本号无效", ok: false)
            }
            return
        }

        updateInFlight = true
        applyUpdateState(.checking)

        UpdateCheck.fetchLatest { [weak self] result in
            let evaluated = result.flatMap { release in
                UpdateCheck.evaluate(
                    current: current,
                    release: release,
                    arch: UpdateCheck.currentArch
                )
            }
            DispatchQueue.main.async {
                guard let self = self else { return }
                self.updateInFlight = false
                switch evaluated {
                case .success(.available(let plan)):
                    self.updatePlan = plan
                    let version = plan.release.version.description
                    self.applyUpdateState(.available(version))
                    Log.write("检查更新：发现新版本 v\(version)")
                    if manual {
                        self.confirmAndInstall(plan)
                    }
                case .success(.upToDate):
                    self.updatePlan = nil
                    self.applyUpdateState(.idle)
                    if manual {
                        self.showHUDMessage("✓ 已是最新版本（v\(current.description)）", ok: true)
                    }
                case .failure(let error):
                    self.updatePlan = nil
                    self.applyUpdateState(.idle)
                    Log.write("检查更新失败：\(error)")
                    if manual {
                        self.showHUDMessage("✕ 检查更新失败：\(error)", ok: false)
                    }
                }
            }
        }
    }

    private func confirmAndInstall(_ plan: UpdatePlan) {
        if busy {
            showHUDMessage("正在执行模型操作，请稍后再试", ok: false)
            return
        }
        guard !updateInFlight, !promptingUpdate else { return }
        promptingUpdate = true
        defer { promptingUpdate = false }

        NSApp.activate(ignoringOtherApps: true)

        switch Updater.checkInstallLocation(bundlePath: Bundle.main.bundlePath) {
        case .blocked(let reason):
            let alert = NSAlert()
            alert.messageText = "无法自动升级"
            alert.informativeText = reason
            alert.alertStyle = .warning
            alert.addButton(withTitle: "打开下载页面")
            alert.addButton(withTitle: "好")
            if alert.runModal() == .alertFirstButtonReturn {
                NSWorkspace.shared.open(UpdateCheck.safeReleasePageURL(from: plan.release.htmlURL))
            }
            Log.write("自动升级被位置检查拦截：\(reason)")
            return
        case .ok:
            break
        }

        let version = plan.release.version.description
        let prompt = UpdateCheck.promptText(version: version, notes: plan.release.notes)
        let alert = NSAlert()
        alert.messageText = prompt.title
        alert.informativeText = prompt.body
        alert.alertStyle = .informational
        alert.addButton(withTitle: "立即升级")
        alert.addButton(withTitle: "取消")
        guard alert.runModal() == .alertFirstButtonReturn else { return }

        if busy {
            showHUDMessage("正在执行模型操作，请稍后再试", ok: false)
            return
        }
        installUpdate(plan)
    }

    private func installUpdate(_ plan: UpdatePlan) {
        guard !updateInFlight else { return }
        let version = plan.release.version.description
        updateInFlight = true
        applyUpdateState(.downloading(nil))

        let currentBundleURL = Bundle.main.bundleURL
        let tmpDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("GoForBuddy-update-\(UUID().uuidString)")

        let fail: (Error) -> Void = { [weak self] error in
            try? FileManager.default.removeItem(at: tmpDir)
            let rawMessage = (error as? UpdateError)?.description ?? error.localizedDescription
            let message = SensitiveData.redact(rawMessage)
            Log.write("升级失败：\(message)")
            DispatchQueue.main.async {
                guard let self = self else { return }
                self.updateInFlight = false
                self.applyUpdateState(.available(version))
                self.showHUDMessage("✕ 升级失败：\(message)", ok: false)
            }
        }

        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            guard let self = self else { return }
            do {
                try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
            } catch {
                fail(UpdateError.io(error.localizedDescription))
                return
            }

            UpdateCheck.download(
                plan,
                into: tmpDir,
                progress: { [weak self] percent in
                    DispatchQueue.main.async {
                        self?.applyUpdateState(.downloading(percent))
                    }
                },
                completion: { [weak self] result in
                    DispatchQueue.global(qos: .userInitiated).async {
                        guard let self = self else {
                            try? FileManager.default.removeItem(at: tmpDir)
                            return
                        }
                        switch result {
                        case .failure(let error):
                            fail(error)
                        case .success(let dmgURL):
                            DispatchQueue.main.async {
                                self.applyUpdateState(.installing)
                            }
                            do {
                                let stagedApp = try Updater.stageApp(fromDMG: dmgURL, into: tmpDir)
                                try Updater.verifySignature(
                                    dmg: dmgURL,
                                    newApp: stagedApp,
                                    currentApp: currentBundleURL,
                                    expectedVersion: plan.release.version
                                )
                                let isBusy = DispatchQueue.main.sync { self.busy }
                                if isBusy {
                                    throw UpdateError.install("正在执行模型操作，请稍后再试")
                                }
                                let script = Updater.helperScript(
                                    pid: getpid(),
                                    staged: stagedApp,
                                    target: currentBundleURL,
                                    cleanupDir: tmpDir,
                                    logPath: Updater.updaterLog
                                )
                                try Updater.launchHelper(script: script, in: tmpDir)
                                let stopMsg = self.stopServer()
                                Log.write("升级前停止代理：\(stopMsg)")
                                DispatchQueue.main.async {
                                    Log.write("开始升级到 v\(version)，应用将退出并自动重启")
                                    NSApp.terminate(nil)
                                }
                            } catch {
                                fail(error)
                            }
                        }
                    }
                }
            )
        }
    }

    @objc private func quit() {
        if let server = currentServer() {
            server.stop()
            replaceServer(nil)
        }
        Log.write("Go for Buddy 退出（内置代理随进程停止）")
        NSApp.terminate(nil)
    }
}
