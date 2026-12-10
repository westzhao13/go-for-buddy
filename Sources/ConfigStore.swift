import Foundation

enum ConfigError: Error, CustomStringConvertible, Equatable {
    case invalid(String)
    case io(String)

    var description: String {
        switch self {
        case .invalid(let message): return message
        case .io(let message): return message
        }
    }
}

enum ConfigStore {
    static var directoryOverride: String?

    private struct Document: Codable {
        var version: Int
        var providers: [ProviderProfile]
    }

    private struct LegacyProfile: Codable {
        var id: String
        var name: String
        var baseURL: String
        var vendor: String
        var apiKeyPlaceholder: String
        var customModels: [CustomModelSpec]?
    }

    private static let lock = NSLock()
    private static var cachedLastGood: [ProviderProfile] = [.opencodeGo]

    static var directory: String {
        directoryOverride ?? Paths.appSupportDirectory
    }

    static var providersPath: String {
        directory + "/providers.json"
    }

    static var activePath: String {
        directory + "/active-provider.json"
    }

    static var lastGood: [ProviderProfile] {
        lock.lock()
        defer { lock.unlock() }
        return cachedLastGood
    }

    static func load() -> Result<[ProviderProfile], ConfigError> {
        Paths.migrateIfNeeded()
        do {
            try FileManager.default.createDirectory(atPath: directory, withIntermediateDirectories: true)
        } catch {
            return .failure(.io("无法创建配置目录：\(error.localizedDescription)"))
        }

        guard FileManager.default.fileExists(atPath: providersPath) else {
            do {
                try save([.opencodeGo])
                return .success([.opencodeGo])
            } catch {
                return .failure(error as? ConfigError ?? .io(error.localizedDescription))
            }
        }

        guard let data = FileManager.default.contents(atPath: providersPath) else {
            return .failure(.io("无法读取 \(providersPath)"))
        }

        if let document = try? JSONDecoder().decode(Document.self, from: data) {
            guard document.version == 2 else {
                return .failure(.invalid("providers.json 版本 \(document.version) 不受支持，当前需要版本 2"))
            }
            let errors = ProviderValidation.validate(document.providers, port: UInt16(clamping: Const.port))
            guard errors.isEmpty else {
                return .failure(.invalid("providers.json 校验失败：\(errors.joined(separator: "；"))"))
            }
            remember(document.providers)
            return .success(document.providers)
        }

        if let legacy = try? JSONDecoder().decode([LegacyProfile].self, from: data) {
            do {
                let migrated = legacy.map { profile -> ProviderProfile in
                    if profile.id == ProviderProfile.opencodeGo.id {
                        return .opencodeGo
                    }
                    return ProviderProfile(
                        id: profile.id,
                        kind: .custom,
                        name: profile.name,
                        vendor: profile.vendor,
                        upstreamBaseURL: profile.baseURL,
                        injectSessionHeader: false,
                        userAgent: "GoForBuddy/\(Const.version)",
                        clientAPIKey: "bridge",
                        customModels: profile.customModels
                    )
                }
                try save(migrated)
                for profile in legacy where profile.id != ProviderProfile.opencodeGo.id {
                    if isPlausibleLegacyKey(profile.apiKeyPlaceholder) {
                        try? CredentialStore.setKey(profile.apiKeyPlaceholder, for: profile.id)
                    }
                }
                return .success(migrated)
            } catch {
                return .failure(error as? ConfigError ?? .io("v1 配置迁移失败：\(error.localizedDescription)"))
            }
        }

        return .failure(.invalid("providers.json 解析失败；配置未回退，请修正 JSON 或从备份恢复"))
    }

    static func save(_ list: [ProviderProfile]) throws {
        let errors = ProviderValidation.validate(list, port: UInt16(clamping: Const.port))
        guard errors.isEmpty else {
            throw ConfigError.invalid(errors.joined(separator: "；"))
        }

        let fm = FileManager.default
        do {
            try fm.createDirectory(atPath: directory, withIntermediateDirectories: true)
            if fm.fileExists(atPath: providersPath) {
                let backup = providersPath + ".bak-" + timestamp()
                try? fm.copyItem(atPath: providersPath, toPath: backup)
            }
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
            let data = try encoder.encode(Document(version: 2, providers: list))
            try data.write(to: URL(fileURLWithPath: providersPath), options: .atomic)
            try? fm.setAttributes([.posixPermissions: 0o644], ofItemAtPath: providersPath)
            remember(list)
        } catch {
            throw ConfigError.io("保存 providers.json 失败：\(error.localizedDescription)")
        }
    }

    static func activeID() -> String {
        guard let data = FileManager.default.contents(atPath: activePath),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let id = object["id"] as? String,
              !id.isEmpty else {
            return lastGood.first?.id ?? ProviderProfile.opencodeGo.id
        }
        return id
    }

    static func setActive(id: String) throws {
        let providers = try load().get()
        guard providers.contains(where: { $0.id == id }) else {
            throw ConfigError.invalid("找不到供应商 \(id)")
        }
        let data = try JSONSerialization.data(withJSONObject: ["id": id], options: [.prettyPrinted, .sortedKeys])
        do {
            try FileManager.default.createDirectory(atPath: directory, withIntermediateDirectories: true)
            try data.write(to: URL(fileURLWithPath: activePath), options: .atomic)
        } catch {
            throw ConfigError.io("保存 active-provider.json 失败：\(error.localizedDescription)")
        }
    }

    static func active() -> Result<ProviderProfile, ConfigError> {
        switch load() {
        case .failure(let error):
            return .failure(error)
        case .success(let list):
            guard !list.isEmpty else {
                return .failure(.invalid("providers.json 中没有供应商"))
            }
            let id = activeID()
            guard let profile = list.first(where: { $0.id == id }) else {
                return .failure(.invalid("active-provider.json 指向不存在的供应商：\(id)"))
            }
            return .success(profile)
        }
    }

    private static func remember(_ list: [ProviderProfile]) {
        lock.lock()
        cachedLastGood = list
        lock.unlock()
    }

    private static func isPlausibleLegacyKey(_ value: String) -> Bool {
        let key = value.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !key.isEmpty, key != "bridge" else { return false }
        return !key.contains("替换") && !key.contains("your-key") && !key.contains("placeholder")
    }

    static func timestamp() -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = TimeZone(secondsFromGMT: 0)
        formatter.dateFormat = "yyyyMMdd'T'HHmmss.SSS'Z'"
        return formatter.string(from: Date())
    }
}
