import Foundation

final class LockedBox<Value> {
    private let lock = NSLock()
    private var value: Value

    init(_ value: Value) {
        self.value = value
    }

    func withLock<T>(_ body: (inout Value) -> T) -> T {
        lock.lock()
        defer { lock.unlock() }
        return body(&value)
    }
}

struct CustomModelSpec: Codable, Equatable {
    var id: String
    var name: String?
    var context: Int?
    var vision: Bool?
    var tools: Bool?
    var recommendedAPI: String?
}

enum ProviderKind: String, Codable, Equatable {
    case preset
    case custom
}

enum AppFeatures {
    static let customProvidersEnabled = false

    static func visibleProviders(
        _ profiles: [ProviderProfile],
        customEnabled: Bool = customProvidersEnabled
    ) -> [ProviderProfile] {
        customEnabled ? profiles : profiles.filter { $0.kind == .preset }
    }
}

// MARK: - 供应商画像（数据，不是代码）

struct ProviderProfile: Codable, Equatable {
    var id: String
    var kind: ProviderKind
    var name: String
    var vendor: String
    var upstreamBaseURL: String
    // Preset-only. Retained in the schema so existing version 2 configs still decode.
    var injectSessionHeader: Bool
    var userAgent: String
    var clientAPIKey: String
    var customModels: [CustomModelSpec]?

    static let opencodeGo = ProviderProfile(
        id: "opencode-go",
        kind: .preset,
        name: "OpenCode Go",
        vendor: "OpenCode Go",
        upstreamBaseURL: "https://opencode.ai/inference/go/openai/v1",
        injectSessionHeader: true,
        userAgent: "opencode-go-bridge/1.0 (WorkBuddy)",
        clientAPIKey: "bridge",
        customModels: nil
    )
}

// MARK: - 模型元数据

struct ModelInfo {
    let id: String
    let name: String
    let type: String?
    let context: Int
    let vision: Bool
    let tools: Bool
    let quotaUSD: Int?
    let limitedRegions: Bool
    let trainingRequired: Bool
    let recommendedAPI: String

    init?(json: [String: Any]) {
        guard let id = json["id"] as? String else { return nil }
        self.id = id
        name = (json["name"] as? String) ?? id
        type = json["type"] as? String

        let limit = json["limit"] as? [String: Any]
        context = (limit?["context"] as? NSNumber)?.intValue ?? 0

        let modalities = json["modalities"] as? [String: Any]
        let inputs = modalities?["input"] as? [String] ?? []
        vision = inputs.contains { $0.hasPrefix("image/") }

        let capabilities = json["capabilities"] as? [String: Any]
        tools = ((capabilities?["tools"] as? [String: Any])?["supported"] as? Bool) ?? false

        let go = json["go"] as? [String: Any]
        let usage = go?["monthly_usage"] as? [String: Any]
        quotaUSD = (usage?["go"] as? NSNumber)?.intValue
        limitedRegions = (go?["limited_regions"] as? Bool) ?? false
        trainingRequired = (go?["training"] as? Bool) ?? false

        recommendedAPI = (json["recommended_api"] as? String) ?? "chat-completions"
    }

    init(spec: CustomModelSpec) {
        id = spec.id
        name = spec.name ?? spec.id
        type = "chat"
        context = spec.context ?? 0
        vision = spec.vision ?? false
        tools = spec.tools ?? true
        quotaUSD = nil
        limitedRegions = false
        trainingRequired = false
        recommendedAPI = spec.recommendedAPI ?? "chat-completions"
    }
}

// MARK: - 探活结果

struct ProbeResult: Codable {
    var status: Int?
    var available: Bool
    var toolCalls: Int?
    var latency: Double?
    var error: String?
    var ts: Int
    var reason: String?
}

enum ProbeReason {
    /// 把上游错误翻译成「去哪个设置页开什么」；原文带链接就直接附上
    static func explain(status: Int?, message: String?, model: ModelInfo,
                        profile: ProviderProfile? = nil) -> String? {
        let text = message ?? ""
        if status == 200 { return nil }
        if text.contains("RegionError") || (status == 403 && model.limitedRegions) {
            return "地区限制：Console › Settings › Privacy › Regions 打开 Global"
        }
        if status == 400 && text.lowercased().contains("train") {
            if let link = firstURL(in: text) {
                return "需授权训练数据端点：打开 \(link)"
            }
            return "需授权训练数据端点：Console › Settings › Privacy 打开「Allow paid endpoints that train on request data」"
        }
        if status == 401 || status == 403 {
            let name = profile?.name ?? "当前供应商"
            return "鉴权失败：检查「\(name)」的 API Key 是否有效/有该模型权限"
        }
        if status == 404 {
            return "模型不存在或未对该账号开放"
        }
        if let status = status {
            return "HTTP \(status)：\(text.prefix(160))"
        }
        return text.isEmpty ? "请求失败（无错误信息）" : String(text.prefix(160))
    }

    private static func firstURL(in text: String) -> String? {
        guard let detector = try? NSDataDetector(types: NSTextCheckingResult.CheckingType.link.rawValue) else { return nil }
        let range = NSRange(text.startIndex..., in: text)
        let match = detector.firstMatch(in: text, options: [], range: range)
        guard let url = match?.url else { return nil }
        return url.absoluteString
    }
}

// MARK: - 探活缓存

struct ProbeCache {
    static var pathOverride: String?
    static var path: String {
        pathOverride ?? (Paths.appSupportDirectory + "/probe-cache.json")
    }
    static let successTTL: TimeInterval = 24 * 3600
    static let failureTTL: TimeInterval = 30 * 60

    var entries: [String: ProbeResult]

    static func load() -> ProbeCache {
        guard let data = FileManager.default.contents(atPath: path),
              let decoded = try? JSONDecoder().decode([String: ProbeResult].self, from: data) else {
            return ProbeCache(entries: [:])
        }
        return ProbeCache(entries: decoded)
    }

    static func cacheKey(profile: ProviderProfile, modelID: String) -> String {
        "\(profile.id)|\(profile.upstreamBaseURL)|\(modelID)"
    }

    mutating func store(_ result: ProbeResult, profile: ProviderProfile, modelID: String) {
        entries[Self.cacheKey(profile: profile, modelID: modelID)] = result
    }

    func reusable(profile: ProviderProfile, modelID: String, now: Date = Date()) -> ProbeResult? {
        let key = Self.cacheKey(profile: profile, modelID: modelID)
        guard let item = entries[key] else { return nil }
        let age = now.timeIntervalSince1970 - Double(item.ts)
        let ttl = item.available ? ProbeCache.successTTL : ProbeCache.failureTTL
        return age >= 0 && age < ttl ? item : nil
    }

    /// Transitional overload for older call sites until they migrate to profile-aware keys.
    func reusable(_ modelID: String, now: Date = Date()) -> ProbeResult? {
        guard let item = entries[modelID], item.available else { return nil }
        let age = now.timeIntervalSince1970 - Double(item.ts)
        return age < ProbeCache.successTTL ? item : nil
    }

    func save() {
        let dir = (Self.path as NSString).deletingLastPathComponent
        try? FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        guard let data = try? encoder.encode(entries) else { return }
        try? data.write(to: URL(fileURLWithPath: Self.path), options: .atomic)
    }
}
