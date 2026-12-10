import Foundation

enum ProviderValidation {
    static func validate(_ providers: [ProviderProfile], port: UInt16) -> [String] {
        var errors: [String] = []
        var ids = Set<String>()

        for profile in providers {
            if ids.contains(profile.id) {
                errors.append("供应商 id 重复：\(profile.id)")
            }
            ids.insert(profile.id)

            if profile.id.range(of: #"^[a-z0-9][a-z0-9-]*$"#, options: .regularExpression) == nil {
                errors.append("供应商 id 只能使用小写字母、数字和连字符：\(profile.id)")
            }
            if profile.name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                errors.append("供应商 \(profile.id) 的名称不能为空")
            }
            if profile.vendor.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                errors.append("供应商 \(profile.id) 的 vendor 不能为空")
            }
            if profile.clientAPIKey.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                errors.append("供应商 \(profile.id) 的 clientAPIKey 不能为空")
            }

            if let url = URLComponents(string: profile.upstreamBaseURL),
               let scheme = url.scheme?.lowercased(),
               ["http", "https"].contains(scheme),
               let host = url.host,
               !host.isEmpty {
                let effectivePort = url.port ?? (scheme == "https" ? 443 : 80)
                if isLoopback(host), effectivePort == Int(port) {
                    errors.append("供应商 \(profile.id) 的上游不能指向代理自身（127.0.0.1:\(port)）")
                }
            } else {
                errors.append("供应商 \(profile.id) 的 Base URL 无效：\(profile.upstreamBaseURL)")
            }

            if profile.kind == .preset {
                if profile.id != ProviderProfile.opencodeGo.id {
                    errors.append("预置供应商 id 必须为 \(ProviderProfile.opencodeGo.id)")
                }
                if profile.upstreamBaseURL != ProviderProfile.opencodeGo.upstreamBaseURL
                    || profile.injectSessionHeader != ProviderProfile.opencodeGo.injectSessionHeader
                    || profile.userAgent != ProviderProfile.opencodeGo.userAgent {
                    errors.append("OpenCode Go 预置项的上游、会话头和 User-Agent 为只读")
                }
            }

            var modelIDs = Set<String>()
            for model in profile.customModels ?? [] {
                let id = model.id.trimmingCharacters(in: .whitespacesAndNewlines)
                if id.isEmpty {
                    errors.append("供应商 \(profile.id) 包含空模型 id")
                } else if modelIDs.contains(id) {
                    errors.append("供应商 \(profile.id) 的模型 id 重复：\(id)")
                }
                modelIDs.insert(id)
            }
        }
        return errors
    }

    private static func isLoopback(_ host: String) -> Bool {
        let normalized = host.trimmingCharacters(in: CharacterSet(charactersIn: "[]")).lowercased()
        return normalized == "127.0.0.1" || normalized == "localhost" || normalized == "::1"
    }
}
