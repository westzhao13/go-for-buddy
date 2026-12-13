import CryptoKit
import Foundation

struct AppVersion: Comparable, Hashable, CustomStringConvertible {
    let major: Int
    let minor: Int
    let patch: Int

    init?(_ text: String) {
        let stripped = text.hasPrefix("v") ? String(text.dropFirst()) : text
        let parts = stripped.split(separator: ".", omittingEmptySubsequences: false)
        guard parts.count == 3 else { return nil }
        for part in parts {
            guard !part.isEmpty, part.allSatisfy({ $0 >= "0" && $0 <= "9" }) else {
                return nil
            }
        }
        guard let major = Int(parts[0]),
              let minor = Int(parts[1]),
              let patch = Int(parts[2]) else {
            return nil
        }
        self.major = major
        self.minor = minor
        self.patch = patch
    }

    var description: String {
        "\(major).\(minor).\(patch)"
    }

    static func < (lhs: AppVersion, rhs: AppVersion) -> Bool {
        if lhs.major != rhs.major { return lhs.major < rhs.major }
        if lhs.minor != rhs.minor { return lhs.minor < rhs.minor }
        return lhs.patch < rhs.patch
    }
}

struct ReleaseAsset: Equatable {
    let name: String
    let downloadURL: URL
    let size: Int
}

struct ReleaseInfo: Equatable {
    let tag: String
    let version: AppVersion
    let notes: String
    let htmlURL: URL?
    let assets: [ReleaseAsset]
}

struct UpdatePlan: Equatable {
    let release: ReleaseInfo
    let asset: ReleaseAsset
    let checksums: ReleaseAsset
}

enum UpdateCheckOutcome: Equatable {
    case upToDate(latest: AppVersion)
    case available(UpdatePlan)
}

enum UpdateError: Error, Equatable, CustomStringConvertible {
    case network(String)
    case rateLimited
    case http(Int)
    case decode
    case noRelease
    case notEligible
    case missingAsset
    case checksumMismatch
    case tooLarge
    case insecureURL(String)
    case io(String)
    case install(String)

    var description: String {
        switch self {
        case .network(let message):
            return "网络错误：\(SensitiveData.redact(message))"
        case .rateLimited:
            return "GitHub 接口限流，请稍后再试"
        case .http(let status):
            return "GitHub 接口返回 HTTP \(status)"
        case .decode:
            return "无法解析版本信息"
        case .noRelease:
            return "未找到正式发布版本"
        case .notEligible:
            return "最新版本是预发布或草稿，已忽略"
        case .missingAsset:
            return "该版本没有适用于本机的安装包"
        case .checksumMismatch:
            return "安装包校验失败（SHA-256 不匹配）"
        case .tooLarge:
            return "安装包大小超出限制"
        case .insecureURL(let url):
            return "下载地址不安全：\(SensitiveData.redact(url))"
        case .io(let message):
            return "文件读写失败：\(SensitiveData.redact(message))"
        case .install(let message):
            return SensitiveData.redact(message)
        }
    }
}

enum UpdateMenuState: Equatable {
    case idle
    case checking
    case available(String)
    case downloading(Int?)
    case installing

    var title: String {
        switch self {
        case .idle:
            return "检查更新…"
        case .checking:
            return "正在检查更新…"
        case .available(let version):
            return "立即升级到 v\(version)…"
        case .downloading(let percent):
            if let percent = percent {
                return "下载更新 \(percent)%…"
            }
            return "下载更新…"
        case .installing:
            return "正在安装更新…"
        }
    }

    var isEnabled: Bool {
        switch self {
        case .idle, .available:
            return true
        case .checking, .downloading, .installing:
            return false
        }
    }
}

private final class UpdateRedirectDelegate: NSObject, URLSessionTaskDelegate {
    private let allowLoopbackHTTP: Bool
    private let maxRedirects = 10
    private let lock = NSLock()
    private var redirectCount = 0
    private var _rejectedRedirectURL: String?
    private var _tooManyRedirects = false

    init(allowLoopbackHTTP: Bool) {
        self.allowLoopbackHTTP = allowLoopbackHTTP
    }

    var rejectedRedirectURL: String? {
        lock.lock()
        defer { lock.unlock() }
        return _rejectedRedirectURL
    }

    var tooManyRedirects: Bool {
        lock.lock()
        defer { lock.unlock() }
        return _tooManyRedirects
    }

    func urlSession(
        _ session: URLSession,
        task: URLSessionTask,
        willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest,
        completionHandler: @escaping (URLRequest?) -> Void
    ) {
        lock.lock()
        redirectCount += 1
        let exceeded = redirectCount > maxRedirects
        if exceeded {
            _tooManyRedirects = true
        }
        lock.unlock()

        if exceeded {
            task.cancel()
            completionHandler(nil)
            return
        }

        guard let targetURL = request.url else {
            lock.lock()
            _rejectedRedirectURL = ""
            lock.unlock()
            task.cancel()
            completionHandler(nil)
            return
        }

        let sourceScheme = response.url?.scheme?.lowercased()
            ?? task.currentRequest?.url?.scheme?.lowercased()
            ?? task.originalRequest?.url?.scheme?.lowercased()
        let targetScheme = targetURL.scheme?.lowercased()
        let isDowngrade = sourceScheme == "https" && targetScheme != "https"

        if isDowngrade || !UpdateCheck.isAllowed(targetURL, allowLoopbackHTTP: allowLoopbackHTTP) {
            lock.lock()
            _rejectedRedirectURL = targetURL.absoluteString
            lock.unlock()
            task.cancel()
            completionHandler(nil)
            return
        }

        completionHandler(request)
    }
}

enum UpdateCheck {
    static let defaultEndpoint = URL(
        string: "https://api.github.com/repos/westzhao13/go-for-buddy/releases/latest"
    )!
    static let apiEnvKey = "GOFORBUDDY_UPDATE_API"
    static let checksumsAssetName = "SHA256SUMS.txt"
    static let checkTimeout: TimeInterval = 15
    static let maxChecksumsBytes = 64 * 1024
    static let maxPackageBytes = 100 * 1024 * 1024
    static let promptMaxChars = 600
    static let promptMaxLines = 12

    /// 测试接缝：仅用于单元测试注入内存 URLProtocol 桩，生产环境为 nil。
    static var urlProtocolClasses: [AnyClass]?

    static var currentArch: String {
        #if arch(arm64)
        return "arm64"
        #else
        return "x86_64"
        #endif
    }

    static var allowLoopbackHTTP: Bool {
        configuredEndpoint().allowLoopbackHTTP
    }

    static var endpoint: URL {
        configuredEndpoint().url ?? defaultEndpoint
    }

    private static func configuredEndpoint(
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> (url: URL?, raw: String, allowLoopbackHTTP: Bool) {
        if let raw = environment[apiEnvKey]?.trimmingCharacters(in: .whitespacesAndNewlines),
           !raw.isEmpty {
            return (url: URL(string: raw), raw: raw, allowLoopbackHTTP: true)
        }
        return (url: defaultEndpoint, raw: defaultEndpoint.absoluteString, allowLoopbackHTTP: false)
    }

    static func parseRelease(_ data: Data) -> Result<ReleaseInfo, UpdateError> {
        guard let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return .failure(.decode)
        }
        if (root["draft"] as? Bool) == true || (root["prerelease"] as? Bool) == true {
            return .failure(.notEligible)
        }
        guard let tag = root["tag_name"] as? String,
              let version = AppVersion(tag),
              let rawAssets = root["assets"] as? [[String: Any]] else {
            return .failure(.decode)
        }

        var assets: [ReleaseAsset] = []
        assets.reserveCapacity(rawAssets.count)
        for item in rawAssets {
            guard let name = item["name"] as? String,
                  let urlText = item["browser_download_url"] as? String,
                  let url = URL(string: urlText),
                  let sizeNumber = item["size"] as? NSNumber else {
                return .failure(.decode)
            }
            assets.append(ReleaseAsset(name: name, downloadURL: url, size: sizeNumber.intValue))
        }

        let notes = (root["body"] as? String) ?? ""
        let htmlURL = (root["html_url"] as? String).flatMap(URL.init(string:))
        return .success(
            ReleaseInfo(
                tag: tag,
                version: version,
                notes: notes,
                htmlURL: htmlURL,
                assets: assets
            )
        )
    }

    static func expectedAssetName(version: AppVersion, arch: String) -> String {
        "GoForBuddy-\(version.description)-\(arch).dmg"
    }

    static func evaluate(
        current: AppVersion,
        release: ReleaseInfo,
        arch: String
    ) -> Result<UpdateCheckOutcome, UpdateError> {
        if release.version <= current {
            return .success(.upToDate(latest: release.version))
        }
        let targetName = expectedAssetName(version: release.version, arch: arch)
        guard let asset = release.assets.first(where: { $0.name == targetName }),
              let checksums = release.assets.first(where: { $0.name == checksumsAssetName }) else {
            return .failure(.missingAsset)
        }
        return .success(.available(UpdatePlan(release: release, asset: asset, checksums: checksums)))
    }

    static func parseChecksums(_ text: String) -> [String: String] {
        var result: [String: String] = [:]
        for rawLine in text.components(separatedBy: .newlines) {
            let line = rawLine.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !line.isEmpty else { continue }
            guard let splitIndex = line.firstIndex(where: { $0 == " " || $0 == "\t" }) else {
                continue
            }
            let hash = String(line[..<splitIndex])
            guard hash.count == 64, hash.allSatisfy(isASCIIHexDigit) else {
                continue
            }
            var filename = String(line[splitIndex...]).trimmingCharacters(in: .whitespaces)
            if filename.hasPrefix("*") {
                filename.removeFirst()
            }
            guard !filename.isEmpty else { continue }
            result[filename] = hash.lowercased()
        }
        return result
    }

    static func sha256Hex(fileAt url: URL) throws -> String {
        do {
            let handle = try FileHandle(forReadingFrom: url)
            defer { try? handle.close() }
            var hasher = SHA256()
            while true {
                guard let chunk = try handle.read(upToCount: 64 * 1024), !chunk.isEmpty else {
                    break
                }
                hasher.update(data: chunk)
            }
            let digest = hasher.finalize()
            return digest.map { String(format: "%02x", $0) }.joined()
        } catch {
            throw UpdateError.io(SensitiveData.redact(error.localizedDescription))
        }
    }

    static func isAllowed(_ url: URL, allowLoopbackHTTP: Bool) -> Bool {
        guard let scheme = url.scheme?.lowercased(),
              let host = url.host?.lowercased(),
              !host.isEmpty else {
            return false
        }
        if allowLoopbackHTTP {
            if scheme == "https" {
                return true
            }
            if scheme == "http" {
                return host == "127.0.0.1" || host == "localhost"
            }
            return false
        }

        guard scheme == "https" else { return false }
        if host == "github.com" || host == "api.github.com" {
            return true
        }
        let suffix = ".githubusercontent.com"
        return host.hasSuffix(suffix) && host.count > suffix.count && !host.hasPrefix(".")
    }

    static func promptText(version: String, notes: String) -> (title: String, body: String) {
        let title = "升级到 v\(version)？"
        let intro = "升级会重启 Go for Buddy，代理会短暂中断；API Key、配置和缓存保留。"
        let normalized = notes
            .replacingOccurrences(of: "\r\n", with: "\n")
            .replacingOccurrences(of: "\r", with: "\n")
            .trimmingCharacters(in: .whitespacesAndNewlines)
        guard !normalized.isEmpty else {
            return (title: title, body: intro)
        }

        let lines = normalized.components(separatedBy: "\n")
        var truncated = false
        let lineLimited: String
        if lines.count > promptMaxLines {
            lineLimited = lines.prefix(promptMaxLines).joined(separator: "\n")
            truncated = true
        } else {
            lineLimited = normalized
        }

        let charLimited: String
        if lineLimited.count > promptMaxChars {
            charLimited = String(lineLimited.prefix(promptMaxChars))
            truncated = true
        } else {
            charLimited = lineLimited
        }

        let finalNotes = truncated ? charLimited + "…" : charLimited
        return (title: title, body: "\(intro)\n\n\(finalNotes)")
    }

    static func fetchLatest(completion: @escaping (Result<ReleaseInfo, UpdateError>) -> Void) {
        let config = configuredEndpoint()
        guard let url = config.url else {
            completion(.failure(.insecureURL(config.raw)))
            return
        }
        fetchLatest(from: url, allowLoopbackHTTP: config.allowLoopbackHTTP, completion: completion)
    }

    static func fetchLatest(
        from url: URL,
        allowLoopbackHTTP: Bool,
        completion: @escaping (Result<ReleaseInfo, UpdateError>) -> Void
    ) {
        guard isAllowed(url, allowLoopbackHTTP: allowLoopbackHTTP) else {
            completion(.failure(.insecureURL(url.absoluteString)))
            return
        }

        var request = URLRequest(url: url)
        request.httpMethod = "GET"
        request.timeoutInterval = checkTimeout
        request.cachePolicy = .reloadIgnoringLocalCacheData
        request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
        request.setValue("GoForBuddy/\(Const.version)", forHTTPHeaderField: "User-Agent")

        let sessionConfig = URLSessionConfiguration.ephemeral
        sessionConfig.timeoutIntervalForRequest = checkTimeout
        sessionConfig.timeoutIntervalForResource = checkTimeout
        if let host = url.host?.lowercased(), host == "127.0.0.1" || host == "localhost" {
            sessionConfig.connectionProxyDictionary = [:]
        }
        if let protocolClasses = urlProtocolClasses {
            sessionConfig.protocolClasses = protocolClasses
        }

        let delegate = UpdateRedirectDelegate(allowLoopbackHTTP: allowLoopbackHTTP)
        let session = URLSession(configuration: sessionConfig, delegate: delegate, delegateQueue: nil)
        let task = session.dataTask(with: request) { data, response, error in
            if let rejected = delegate.rejectedRedirectURL {
                completion(.failure(.insecureURL(rejected)))
                return
            }
            if delegate.tooManyRedirects {
                completion(.failure(.network("重定向次数过多")))
                return
            }
            if let error = error {
                completion(.failure(.network(SensitiveData.redact(error.localizedDescription))))
                return
            }
            guard let http = response as? HTTPURLResponse else {
                completion(.failure(.network("无效的 HTTP 响应")))
                return
            }
            switch http.statusCode {
            case 200:
                completion(parseRelease(data ?? Data()))
            case 403, 429:
                completion(.failure(.rateLimited))
            case 404:
                completion(.failure(.noRelease))
            default:
                completion(.failure(.http(http.statusCode)))
            }
        }
        task.resume()
        session.finishTasksAndInvalidate()
    }

    private static func isASCIIHexDigit(_ char: Character) -> Bool {
        guard let scalar = char.unicodeScalars.first, char.unicodeScalars.count == 1 else {
            return false
        }
        switch scalar.value {
        case 0x30...0x39, 0x41...0x46, 0x61...0x66:
            return true
        default:
            return false
        }
    }
}
