import Foundation

enum SensitiveData {
    private struct Rule {
        let regex: NSRegularExpression
        let template: String

        init?(_ pattern: String, _ template: String) {
            guard let regex = try? NSRegularExpression(pattern: pattern) else { return nil }
            self.regex = regex
            self.template = template
        }
    }

    /// 编译一次、复用到底；NSRegularExpression 匹配是线程安全的。
    private static let rules: [Rule] = [
        Rule(#"(?i)\bBearer\s+[^\s",}]+"#, "Bearer <redacted>"),
        Rule(#"(?i)\bAuthorization\s*[:=]\s*Basic\s+[^\s",}]+"#, "Authorization: Basic <redacted>"),
        Rule(
            #"(?i)\b(OPENCODE_GO_API_KEY|clientAPIKey|(?:x-)?api[_-]?key|access[_-]?token|refresh[_-]?token|id[_-]?token|auth[_-]?token|password|passwd|secret|token|set-cookie|cookie)\s*[:=]\s*(?=[^\s",}]{12,})(?=[^\s",}]*[A-Za-z])[^\s",}]+"#,
            "$1=<redacted>"
        ),
        Rule(#"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b"#, "<jwt>"),
        Rule(#"(?i)\b[A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}\b"#, "<email>"),
        Rule(#"\bwrk_[A-Za-z0-9]+"#, "<workspace>"),
        Rule(#"\bses_[A-Fa-f0-9]{8,}"#, "<session>"),
        Rule(#"\bsk-[A-Za-z0-9_-]{8,}"#, "sk-<redacted>"),
    ].compactMap { $0 }

    static func redact(_ value: String, additionalSecrets: [String] = []) -> String {
        var text = value
        for secret in knownSecrets(additionalSecrets) {
            text = text.replacingOccurrences(of: secret, with: "<redacted>")
            if let encoded = secret.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) {
                text = text.replacingOccurrences(of: encoded, with: "<redacted>")
            }
        }
        text = text.replacingOccurrences(of: NSHomeDirectory(), with: "~")
        for rule in rules {
            text = rule.regex.stringByReplacingMatches(
                in: text,
                range: NSRange(text.startIndex..., in: text),
                withTemplate: rule.template
            )
        }
        return text
    }

    static func print(_ value: String, terminator: String = "\n") {
        Swift.print(redact(value), terminator: terminator)
    }

    static func writeError(_ value: String) {
        FileHandle.standardError.write(Data((redact(value) + "\n").utf8))
    }

    private static func knownSecrets(_ additionalSecrets: [String]) -> [String] {
        var values = CredentialStore.allValues()
        values.append(contentsOf: additionalSecrets)
        if let key = ProcessInfo.processInfo.environment["OPENCODE_GO_API_KEY"] {
            values.append(key)
        }
        if let key = CredentialStore.parseDotEnv(
            path: ("~/.hermes/.env" as NSString).expandingTildeInPath
        )["OPENCODE_GO_API_KEY"] {
            values.append(key)
        }
        values.append(contentsOf: providerSecrets(at: [
            Paths.legacyAppSupportDirectory + "/providers.json",
            ConfigStore.providersPath,
        ]))
        return Array(Set(values.map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }))
            .filter { $0.count >= 8 }
            .sorted { $0.count > $1.count }
    }

    static func providerSecrets(at paths: [String]) -> [String] {
        var values: [String] = []
        for path in paths {
            guard let data = FileManager.default.contents(atPath: path),
                  let object = try? JSONSerialization.jsonObject(with: data) else { continue }
            collectSecrets(in: object, into: &values)
        }
        return values
    }

    private static func collectSecrets(in object: Any, into values: inout [String]) {
        if let dictionary = object as? [String: Any] {
            for (key, value) in dictionary {
                let normalized = key.lowercased()
                if ["apikeyplaceholder", "apikey", "clientapikey", "authorization",
                    "token", "secret", "password"].contains(normalized),
                   let text = value as? String {
                    values.append(text)
                }
                collectSecrets(in: value, into: &values)
            }
        } else if let array = object as? [Any] {
            for value in array {
                collectSecrets(in: value, into: &values)
            }
        }
    }
}
