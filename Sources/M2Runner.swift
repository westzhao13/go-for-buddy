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

    var description: String {
        switch self {
        case .noAvailableModels:
            return "本次没有可用模型，未改动 models.json"
        case .invalidFile:
            return "WorkBuddy 配置文件结构无效"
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

    private static func partitionExisting(
        profile: ProviderProfile
    ) throws -> (ours: [[String: Any]], foreign: [[String: Any]], shape: FileShape) {
        guard FileManager.default.fileExists(atPath: configPath) else {
            return ([], [], .objectWithModels)
        }
        guard let data = FileManager.default.contents(atPath: configPath),
              let object = try? JSONSerialization.jsonObject(with: data) else {
            throw WorkBuddyError.invalidFile
        }
        // WorkBuddy normalizes models.json to a top-level array after it adopts
        // the file. Both shapes carry the same entry schema, so writes must
        // preserve whichever shape is already on disk.
        let models: [[String: Any]]
        let shape: FileShape
        if let document = object as? [String: Any],
           let rows = document["models"] as? [[String: Any]] {
            models = rows
            shape = .objectWithModels
        } else if let rows = object as? [[String: Any]] {
            models = rows
            shape = .topLevelArray
        } else {
            throw WorkBuddyError.invalidFile
        }

        var ours: [[String: Any]] = []
        var foreign: [[String: Any]] = []
        for row in models {
            if let providerID = row["providerId"] as? String {
                if providerID == profile.id {
                    ours.append(row)
                } else {
                    foreign.append(row)
                }
            } else if (row["vendor"] as? String) == profile.vendor {
                // Adopt entries generated before providerId was introduced.
                ours.append(row)
            } else {
                foreign.append(row)
            }
        }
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
        let directory = (configPath as NSString).deletingLastPathComponent
        try fm.createDirectory(atPath: directory, withIntermediateDirectories: true)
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

        let temp = configPath + ".tmp-\(UUID().uuidString)"
        try data.write(to: URL(fileURLWithPath: temp), options: .atomic)
        do {
            if fm.fileExists(atPath: configPath) {
                _ = try fm.replaceItemAt(
                    URL(fileURLWithPath: configPath),
                    withItemAt: URL(fileURLWithPath: temp),
                    backupItemName: nil,
                    options: []
                )
            } else {
                try fm.moveItem(atPath: temp, toPath: configPath)
            }
        } catch {
            try? fm.removeItem(atPath: temp)
            throw error
        }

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
        try fm.copyItem(atPath: configPath, toPath: backup)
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

// MARK: - CLI

struct M2CLI {
    static func run(modelsOnly: Bool, write: Bool) -> Int32 {
        do {
            let profile = try ConfigStore.active().get()
            let catalog = Catalog(profile: profile)
            guard let base = catalog.baseURL else {
                print("本地代理地址无效")
                return 2
            }
            let all = try catalog.fetchModels()
            let chat = all.filter { $0.type == "chat" }.sorted { $0.id < $1.id }
            print("模型总数 \(all.count) · chat \(chat.count) · 供应商 \(profile.name)")

            if modelsOnly {
                for model in chat {
                    let quota = model.quotaUSD.map { "$\($0)" } ?? "-"
                    print("\(model.id)\t\(model.name)\tctx=\(model.context)\tvision=\(model.vision)\ttools=\(model.tools)\tquota=\(quota)")
                }
                return 0
            }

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
            print("缓存命中 \(chat.count - todo.count) · 需要实测 \(todo.count)")

            if !todo.isEmpty {
                var lastPrint = 0
                let fresh = Catalog.probeAll(models: todo, base: base, profile: profile) {
                    done, total in
                    if done == total || done - lastPrint >= 5 {
                        lastPrint = done
                        FileHandle.standardError.write(Data("  测试 \(done)/\(total)\n".utf8))
                    }
                }
                for (id, result) in fresh {
                    results[id] = result
                    cache.store(result, profile: profile, modelID: id)
                }
                cache.save()
            }

            let available = chat.filter { results[$0.id]?.available == true }
            let locked = chat.filter { results[$0.id]?.available != true }
            for model in chat {
                let result = results[model.id]
                let state = result?.available == true ? "可用" : "锁定"
                print("\(state)\t\(model.id)\t\(result?.reason ?? "")")
            }
            print("汇总：可用 \(available.count) / 锁定 \(locked.count)")

            if write {
                let report = try WorkBuddyAdapter.write(models: available, profile: profile)
                print("已写入 \(report.written) 条 · 保留其他供应商 \(report.preserved) 条 → \(report.path)")
                print("备份：\(report.backupPath ?? "无")")
            }
            return 0
        } catch {
            print("失败：\(error)")
            return 1
        }
    }
}
