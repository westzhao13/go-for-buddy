import Foundation

enum CredentialStore {
    static var directoryOverride: String?

    private struct Document: Codable {
        var version: Int
        var keys: [String: String]
    }

    private static let lock = NSLock()

    static var directory: String {
        directoryOverride ?? Paths.appSupportDirectory
    }

    static var path: String {
        directory + "/credentials.json"
    }

    static func key(for providerID: String) -> String? {
        try? load().keys[providerID]
    }

    static func allValues() -> [String] {
        guard let document = try? load() else { return [] }
        return Array(document.keys.values)
    }

    static func setKey(_ key: String, for providerID: String) throws {
        lock.lock()
        defer { lock.unlock() }

        var document = try loadUnlocked()
        let trimmed = key.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            document.keys.removeValue(forKey: providerID)
        } else {
            document.keys[providerID] = trimmed
        }
        try writeUnlocked(document)
    }

    static func removeKey(for providerID: String) throws {
        try setKey("", for: providerID)
    }

    @discardableResult
    static func importLegacyIfNeeded(
        environment: [String: String] = ProcessInfo.processInfo.environment,
        envFile: String? = nil
    ) -> Bool {
        guard key(for: ProviderProfile.opencodeGo.id) == nil else { return false }
        let environmentKey = environment["OPENCODE_GO_API_KEY"].flatMap(nonEmpty)
        let dotEnv = parseDotEnv(path: envFile ?? ("~/.hermes/.env" as NSString).expandingTildeInPath)
        let key = environmentKey ?? dotEnv["OPENCODE_GO_API_KEY"].flatMap(nonEmpty)
        guard let key = key else { return false }
        do {
            try setKey(key, for: ProviderProfile.opencodeGo.id)
            return true
        } catch {
            return false
        }
    }

    static func parseDotEnv(path: String) -> [String: String] {
        guard let text = try? String(contentsOfFile: path, encoding: .utf8) else { return [:] }
        var result: [String: String] = [:]
        for rawLine in text.split(separator: "\n", omittingEmptySubsequences: false) {
            var line = rawLine.trimmingCharacters(in: .whitespaces)
            if line.hasPrefix("export ") {
                line = String(line.dropFirst("export ".count)).trimmingCharacters(in: .whitespaces)
            }
            guard !line.isEmpty, !line.hasPrefix("#"), let equals = line.firstIndex(of: "=") else {
                continue
            }
            let name = line[..<equals].trimmingCharacters(in: .whitespaces)
            var value = line[line.index(after: equals)...].trimmingCharacters(in: .whitespaces)
            if value.count >= 2,
               (value.first == "\"" || value.first == "'"),
               value.last == value.first {
                value = String(value.dropFirst().dropLast())
            } else if let comment = value.firstIndex(of: "#") {
                value = String(value[..<comment]).trimmingCharacters(in: .whitespaces)
            }
            if !name.isEmpty {
                result[name] = value
            }
        }
        return result
    }

    private static func load() throws -> Document {
        lock.lock()
        defer { lock.unlock() }
        return try loadUnlocked()
    }

    private static func loadUnlocked() throws -> Document {
        guard FileManager.default.fileExists(atPath: path) else {
            return Document(version: 1, keys: [:])
        }
        // 历史版本可能留下 0644 的明文凭据文件，读到就顺手收紧。
        PrivateFile.protect(path)
        guard let data = FileManager.default.contents(atPath: path),
              let document = try? JSONDecoder().decode(Document.self, from: data) else {
            throw ConfigError.invalid("credentials.json 解析失败")
        }
        guard document.version == 1 else {
            throw ConfigError.invalid("credentials.json 版本不受支持")
        }
        return document
    }

    private static func writeUnlocked(_ document: Document) throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        let data = try encoder.encode(document)
        do {
            try PrivateFile.write(data, to: path)
        } catch {
            throw error as? ConfigError ?? .io("保存 credentials.json 失败：\(error.localizedDescription)")
        }
    }

    private static func nonEmpty(_ value: String) -> String? {
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }
}
