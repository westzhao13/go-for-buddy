import Foundation

// MARK: - Catalog and probe

enum CatalogError: Error, CustomStringConvertible {
    case badURL
    case badResponse
    case http(Int)
    case decode

    var description: String {
        switch self {
        case .badURL: return "本地代理地址无效"
        case .badResponse: return "上游响应异常"
        case .http(let code): return "HTTP \(code)"
        case .decode: return "模型清单解析失败"
        }
    }
}

struct Catalog {
    let profile: ProviderProfile
    let port: Int

    init(profile: ProviderProfile, port: Int = Const.port) {
        self.profile = profile
        self.port = port
    }

    var baseURL: URL? {
        URL(string: "http://127.0.0.1:\(port)/v1")
    }

    func fetchModels(timeout: TimeInterval = 20, useExplicitModels: Bool = true) throws -> [ModelInfo] {
        if useExplicitModels, let custom = profile.customModels, !custom.isEmpty {
            return custom.map(ModelInfo.init(spec:))
        }
        guard let base = baseURL else { throw CatalogError.badURL }
        var request = URLRequest(url: base.appendingPathComponent("models"))
        request.httpMethod = "GET"
        request.timeoutInterval = timeout

        let semaphore = DispatchSemaphore(value: 0)
        let outcome = LockedBox<Result<[ModelInfo], Error>>(.failure(CatalogError.badResponse))
        URLSession.shared.dataTask(with: request) { data, response, error in
            defer { semaphore.signal() }
            if let error = error {
                outcome.withLock { $0 = .failure(error) }
                return
            }
            guard let http = response as? HTTPURLResponse else {
                outcome.withLock { $0 = .failure(CatalogError.badResponse) }
                return
            }
            guard http.statusCode == 200, let data = data else {
                outcome.withLock { $0 = .failure(CatalogError.http(http.statusCode)) }
                return
            }
            guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
                  let rows = object["data"] as? [[String: Any]] else {
                outcome.withLock { $0 = .failure(CatalogError.decode) }
                return
            }
            outcome.withLock { $0 = .success(rows.compactMap(ModelInfo.init(json:))) }
        }.resume()
        semaphore.wait()
        return try outcome.withLock { $0 }.get()
    }

    static func probe(model: ModelInfo, base: URL, profile: ProviderProfile,
                      timeout: TimeInterval = 25) -> ProbeResult {
        let started = Date()
        var request = URLRequest(url: base.appendingPathComponent("chat/completions"))
        request.httpMethod = "POST"
        request.timeoutInterval = timeout
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")

        let body: [String: Any] = [
            "model": model.id,
            "messages": [["role": "user", "content": "ping"]],
            "max_tokens": 16,
            "tools": [[
                "type": "function",
                "function": [
                    "name": "noop",
                    "description": "noop",
                    "parameters": ["type": "object", "properties": [String: Any]()],
                ],
            ]],
            "tool_choice": "auto",
        ]
        request.httpBody = try? JSONSerialization.data(withJSONObject: body)

        let semaphore = DispatchSemaphore(value: 0)
        let statusBox = LockedBox<Int?>(nil)
        let messageBox = LockedBox<String?>(nil)
        let toolCallsBox = LockedBox(0)
        URLSession.shared.dataTask(with: request) { data, response, error in
            defer { semaphore.signal() }
            if let error = error {
                messageBox.withLock { $0 = error.localizedDescription }
                return
            }
            if let http = response as? HTTPURLResponse {
                statusBox.withLock { $0 = http.statusCode }
            }
            guard let data = data, !data.isEmpty else { return }
            if let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
                if let error = object["error"] as? [String: Any] {
                    let message = (error["message"] as? String) ?? (error["type"] as? String)
                    messageBox.withLock { $0 = message }
                }
                if let choices = object["choices"] as? [[String: Any]],
                   let first = choices.first,
                   let message = first["message"] as? [String: Any],
                   let calls = message["tool_calls"] as? [Any] {
                    toolCallsBox.withLock { $0 = calls.count }
                }
            } else if let text = String(data: data, encoding: .utf8) {
                messageBox.withLock { $0 = text }
            }
        }.resume()
        semaphore.wait()

        let status = statusBox.withLock { $0 }
        let message = messageBox.withLock { $0 }
        let toolCalls = toolCallsBox.withLock { $0 }
        let latency = Date().timeIntervalSince(started)
        let available = status == 200
        let reason = ProbeReason.explain(
            status: status,
            message: message,
            model: model,
            profile: profile
        )
        return ProbeResult(
            status: status,
            available: available,
            toolCalls: available ? toolCalls : nil,
            latency: (latency * 100).rounded() / 100,
            error: available ? nil : message,
            ts: Int(Date().timeIntervalSince1970),
            reason: reason
        )
    }

    static func probeAll(models: [ModelInfo],
                         base: URL,
                         profile: ProviderProfile,
                         concurrency: Int = 6,
                         progress: ((Int, Int) -> Void)? = nil) -> [String: ProbeResult] {
        let lock = NSLock()
        var results: [String: ProbeResult] = [:]
        var done = 0
        let queue = DispatchQueue(label: "goforbuddy.probe", attributes: .concurrent)
        let group = DispatchGroup()
        let slots = DispatchSemaphore(value: max(1, concurrency))

        for model in models {
            group.enter()
            slots.wait()
            queue.async {
                defer {
                    slots.signal()
                    group.leave()
                }
                let result = probe(model: model, base: base, profile: profile)
                lock.lock()
                results[model.id] = result
                done += 1
                let finished = done
                lock.unlock()
                progress?(finished, models.count)
            }
        }
        group.wait()
        return results
    }
}

// MARK: - WorkBuddy adapter

enum WorkBuddyError: Error, CustomStringConvertible {
    case noAvailableModels
    case invalidFile
    case missingConfig
    case nothingManaged

    var description: String {
        switch self {
        case .noAvailableModels:
            return "本次没有可用模型，未改动 models.json"
        case .invalidFile:
            return "WorkBuddy 配置文件结构无效"
        case .missingConfig:
            return "WorkBuddy 配置文件不存在"
        case .nothingManaged:
            return "当前配置里没有 Go for Buddy 写入的模型条目"
        }
    }
}

struct WorkBuddyReport {
    var written: Int
    var preserved: Int
    var backupPath: String?
    var path: String
}

struct WorkBuddyAdapter {
    private enum FileShape {
        case objectWithModels
        case topLevelArray
    }

    static var configPathOverride: String?
    static var configPath: String {
        configPathOverride ?? ("~/.workbuddy/models.json" as NSString).expandingTildeInPath
    }

    /// WorkBuddy 是配置的最终消费者：按 App Bundle 判定是否安装。
    /// plist 读不出来时宽松放行，避免把一次读取失败误判成“未安装”。
    static func isInstalled(
        applicationsDirectories: [String] = [
            "/Applications",
            ("~/Applications" as NSString).expandingTildeInPath,
        ],
        bundleIdentifier: String = "com.tencent.workbuddy.mac"
    ) -> Bool {
        let fileManager = FileManager.default
        for directory in applicationsDirectories {
            let path = directory + "/WorkBuddy.app"
            guard fileManager.fileExists(atPath: path) else { continue }
            guard let bundle = Bundle(url: URL(fileURLWithPath: path)),
                  let identifier = bundle.bundleIdentifier else {
                return true
            }
            if identifier == bundleIdentifier {
                return true
            }
        }
        return false
    }

    /// “还原”的真实语义：撤销我们的植入，而不是还原一份我们自己写的备份。
    /// 删除 Go for Buddy 管理的条目，保留其他供应商；动手前仍先安全备份当前文件。
    static func hasManagedEntries() -> Bool {
        guard let (rows, _) = try? existingRows() else { return false }
        return rows.contains { isManaged($0, profiles: managedProfiles()) }
    }

    @discardableResult
    static func restoreByRemovingManagedEntries() throws -> Int {
        let fileManager = FileManager.default
        guard let (rows, shape) = try existingRows() else {
            throw WorkBuddyError.missingConfig
        }
        let profiles = managedProfiles()
        let foreign = rows.filter { !isManaged($0, profiles: profiles) }
        let removed = rows.count - foreign.count
        guard removed > 0 else {
            throw WorkBuddyError.nothingManaged
        }
        _ = try backupIfNeeded(fileManager: fileManager)
        let payload: Any = shape == .objectWithModels
            ? ["models": foreign] as [String: Any]
            : foreign as [[String: Any]]
        let data = try JSONSerialization.data(
            withJSONObject: payload,
            options: [.prettyPrinted, .sortedKeys]
        )
        try PrivateFile.write(data, to: configPath, hardenDirectory: false)
        return removed
    }

    /// WorkBuddy normalizes models.json to a top-level array after it adopts
    /// the file. Both shapes carry the same entry schema, so writes must
    /// preserve whichever shape is already on disk.
    private static func existingRows() throws -> ([[String: Any]], FileShape)? {
        guard FileManager.default.fileExists(atPath: configPath) else { return nil }
        guard let data = FileManager.default.contents(atPath: configPath),
              let object = try? JSONSerialization.jsonObject(with: data) else {
            throw WorkBuddyError.invalidFile
        }
        if let document = object as? [String: Any],
           let rows = document["models"] as? [[String: Any]] {
            return (rows, .objectWithModels)
        }
        if let rows = object as? [[String: Any]] {
            return (rows, .topLevelArray)
        }
        throw WorkBuddyError.invalidFile
    }

    private static func managedProfiles() -> [ProviderProfile] {
        if case .success(let profiles) = ConfigStore.load(), !profiles.isEmpty {
            return profiles
        }
        return [.opencodeGo]
    }

    private static func isManaged(_ row: [String: Any], profiles: [ProviderProfile]) -> Bool {
        if let providerID = row["providerId"] as? String {
            return profiles.contains { $0.id == providerID }
        }
        if let vendor = row["vendor"] as? String {
            // Adopt entries generated before providerId was introduced.
            return profiles.contains { $0.vendor == vendor }
        }
        return false
    }

    private static func partitionExisting(
        profile: ProviderProfile
    ) throws -> (ours: [[String: Any]], foreign: [[String: Any]], shape: FileShape) {
        guard let (models, shape) = try existingRows() else {
            return ([], [], .objectWithModels)
        }
        let profiles = [profile]
        let ours = models.filter { isManaged($0, profiles: profiles) }
        let foreign = models.filter { !isManaged($0, profiles: profiles) }
        return (ours, foreign, shape)
    }

    /// 预置供应商的显示名保留到 "(Go)"，原名过长时截断中间部分
    static func shortDisplayName(_ name: String, limit: Int = 24) -> String {
        let suffix = " (Go)"
        let budget = limit - suffix.count
        guard name.count > budget else { return name + suffix }
        return String(name.prefix(budget - 1)) + "…" + suffix
    }

    static func makeEntry(model: ModelInfo, profile: ProviderProfile) -> [String: Any] {
        let displayName = profile.kind == .preset ? shortDisplayName(model.name) : model.name
        let clientURL = "http://127.0.0.1:\(Const.port)/v1/chat/completions"
        return [
            "id": model.id,
            "name": displayName,
            "vendor": profile.vendor,
            "providerId": profile.id,
            "apiKey": "bridge",
            "url": clientURL,
            "supportsToolCall": model.tools,
            "supportsImages": model.vision,
        ]
    }

    static func write(models: [ModelInfo], profile: ProviderProfile) throws -> WorkBuddyReport {
        guard !models.isEmpty else { throw WorkBuddyError.noAvailableModels }

        let fm = FileManager.default
        let parts = try partitionExisting(profile: profile)
        let backupPath = try backupIfNeeded(fileManager: fm)

        let ours = models.map { makeEntry(model: $0, profile: profile) }
        let payload: Any = parts.shape == .objectWithModels
            ? ["models": ours + parts.foreign] as [String: Any]
            : ours + parts.foreign as [[String: Any]]
        let data = try JSONSerialization.data(
            withJSONObject: payload,
            options: [.prettyPrinted, .sortedKeys]
        )

        // models.json 属于 WorkBuddy 的目录：只收紧文件本身（0600），不改第三方目录权限。
        try PrivateFile.write(data, to: configPath, hardenDirectory: false)

        guard let check = fm.contents(atPath: configPath),
              let parsed = try? JSONSerialization.jsonObject(with: check) else {
            throw WorkBuddyError.invalidFile
        }
        let valid = (parsed as? [String: Any])?["models"] is [[String: Any]]
            || parsed is [[String: Any]]
        guard valid else {
            throw WorkBuddyError.invalidFile
        }
        return WorkBuddyReport(
            written: ours.count,
            preserved: parts.foreign.count,
            backupPath: backupPath,
            path: configPath
        )
    }

    private static func backupIfNeeded(fileManager fm: FileManager) throws -> String? {
        guard fm.fileExists(atPath: configPath) else { return nil }
        let directory = (configPath as NSString).deletingLastPathComponent
        let name = (configPath as NSString).lastPathComponent
        let builder = name + ".bak-" + ConfigStore.timestamp()
        var backup = directory + "/" + builder
        var suffix = 1
        while fm.fileExists(atPath: backup) {
            backup = directory + "/" + builder + "-\(suffix)"
            suffix += 1
        }
        guard let existing = fm.contents(atPath: configPath) else {
            throw WorkBuddyError.invalidFile
        }
        try PrivateFile.write(existing, to: backup, hardenDirectory: false)
        trimBackups(fileManager: fm, directory: directory, prefix: name + ".bak-")
        return backup
    }

    private static func trimBackups(fileManager fm: FileManager, directory: String, prefix: String) {
        guard let names = try? fm.contentsOfDirectory(atPath: directory) else { return }
        let backups = names.filter { $0.hasPrefix(prefix) }.sorted(by: >)
        for name in backups.dropFirst(5) {
            try? fm.removeItem(atPath: directory + "/" + name)
        }
    }
}

// MARK: - 模型工作流

enum ModelWorkflow {
    struct Outcome {
        let chatModels: [ModelInfo]
        let pendingCount: Int
        let results: [String: ProbeResult]
        let availableModels: [ModelInfo]
        let lockedModels: [ModelInfo]
        let writeReport: WorkBuddyReport?
    }

    /// 拉清单 -> 探活（缓存优先）-> 按需写入 WorkBuddy。UI 与 CLI 共用这一份实现。
    static func run(write: Bool, progress: ((Int, Int) -> Void)? = nil) throws -> Outcome {
        let profile = try ConfigStore.active().get()
        let catalog = Catalog(profile: profile)
        guard let base = catalog.baseURL else { throw CatalogError.badURL }
        let all = try catalog.fetchModels()
        let chat = all.filter { $0.type == "chat" }.sorted { $0.id < $1.id }

        var cache = ProbeCache.load()
        var results: [String: ProbeResult] = [:]
        var todo: [ModelInfo] = []
        for model in chat {
            if let hit = cache.reusable(profile: profile, modelID: model.id) {
                results[model.id] = hit
            } else {
                todo.append(model)
            }
        }
        Log.write("模型清单拉取：全部 \(all.count)，chat \(chat.count)，缓存命中 \(chat.count - todo.count)，待测 \(todo.count)")

        if !todo.isEmpty {
            let fresh = Catalog.probeAll(models: todo, base: base, profile: profile, progress: progress)
            for (id, result) in fresh {
                results[id] = result
                cache.store(result, profile: profile, modelID: id)
                Log.write("探活 \(id)：\(result.available ? "可用" : (result.reason ?? "失败"))")
            }
            cache.save()
        }

        let availableModels = chat.filter { results[$0.id]?.available == true }
        let lockedModels = chat.filter { results[$0.id]?.available != true }
        Log.write("探活结果：可用 \(availableModels.count)，锁定 \(lockedModels.count)")
        for model in lockedModels {
            Log.write("锁定原因 \(model.id)：\(results[model.id]?.reason ?? "未知")")
        }

        let report = write ? try WorkBuddyAdapter.write(models: availableModels, profile: profile) : nil
        if let report = report {
            let backup = report.backupPath.map { URL(fileURLWithPath: $0).lastPathComponent } ?? "无"
            Log.write("WorkBuddy 写入：\(report.path)，写入 \(report.written)，保留 \(report.preserved)，备份 \(backup)")
        }
        return Outcome(
            chatModels: chat,
            pendingCount: todo.count,
            results: results,
            availableModels: availableModels,
            lockedModels: lockedModels,
            writeReport: report
        )
    }

    /// CLI 启动代理后的自动写入：失败只提示，不影响已经跑起来的代理。
    static func autoWriteAfterProxyStart() {
        do {
            let outcome = try run(write: true)
            guard let report = outcome.writeReport else { return }
            SensitiveData.print("自动写入 WorkBuddy 配置：\(report.written) 条 · 保留其他供应商 \(report.preserved) 条 → \(report.path)")
        } catch {
            SensitiveData.print("自动写入失败：\(error)")
        }
    }
}

// MARK: - 模型工作流命令行入口

struct ModelCLI {
    static func run(modelsOnly: Bool, write: Bool) -> Int32 {
        do {
            if modelsOnly {
                let profile = try ConfigStore.active().get()
                let catalog = Catalog(profile: profile)
                let all = try catalog.fetchModels()
                let chat = all.filter { $0.type == "chat" }.sorted { $0.id < $1.id }
                SensitiveData.print("模型总数 \(all.count) · chat \(chat.count) · 供应商 \(profile.name)")
                for model in chat {
                    let quota = model.quotaUSD.map { "$\($0)" } ?? "-"
                    SensitiveData.print("\(model.id)\t\(model.name)\tctx=\(model.context)\tvision=\(model.vision)\ttools=\(model.tools)\tquota=\(quota)")
                }
                return 0
            }

            var lastPrint = 0
            let outcome = try ModelWorkflow.run(write: write) { done, total in
                if done == total || done - lastPrint >= 5 {
                    lastPrint = done
                    SensitiveData.writeError("  测试 \(done)/\(total)")
                }
            }
            let chat = outcome.chatModels
            SensitiveData.print("缓存命中 \(chat.count - outcome.pendingCount) · 需要实测 \(outcome.pendingCount)")
            for model in chat {
                let result = outcome.results[model.id]
                let state = result?.available == true ? "可用" : "锁定"
                SensitiveData.print("\(state)\t\(model.id)\t\(result?.reason ?? "")")
            }
            SensitiveData.print("汇总：可用 \(outcome.availableModels.count) / 锁定 \(outcome.lockedModels.count)")

            if write, let report = outcome.writeReport {
                SensitiveData.print("已写入 \(report.written) 条 · 保留其他供应商 \(report.preserved) 条 → \(report.path)")
                SensitiveData.print("备份：\(report.backupPath ?? "无")")
            }
            return 0
        } catch {
            SensitiveData.print("失败：\(error)")
            return 1
        }
    }
}


