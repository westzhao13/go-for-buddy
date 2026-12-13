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

private class UpdateRedirectDelegate: NSObject, URLSessionTaskDelegate {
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

private final class BoundedDataDelegate: UpdateRedirectDelegate, URLSessionDataDelegate {
    private let maxBytes: Int
    private let completion: (Result<(data: Data, finalURL: URL?), UpdateError>) -> Void
    private let stateLock = NSLock()
    private var buffer = Data()
    private var tooLarge = false
    private var earlyStatusError: UpdateError?
    private var completed = false

    init(
        allowLoopbackHTTP: Bool,
        maxBytes: Int,
        completion: @escaping (Result<(data: Data, finalURL: URL?), UpdateError>) -> Void
    ) {
        self.maxBytes = maxBytes
        self.completion = completion
        super.init(allowLoopbackHTTP: allowLoopbackHTTP)
    }

    func urlSession(
        _ session: URLSession,
        dataTask: URLSessionDataTask,
        didReceive response: URLResponse,
        completionHandler: @escaping (URLSession.ResponseDisposition) -> Void
    ) {
        if let http = response as? HTTPURLResponse, http.statusCode != 200 {
            stateLock.lock()
            earlyStatusError = UpdateCheck.mapHTTPStatus(http.statusCode)
            stateLock.unlock()
            completionHandler(.cancel)
            return
        }
        if response.expectedContentLength > Int64(maxBytes) {
            stateLock.lock()
            tooLarge = true
            stateLock.unlock()
            completionHandler(.cancel)
            return
        }
        completionHandler(.allow)
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        stateLock.lock()
        if buffer.count + data.count > maxBytes {
            tooLarge = true
            stateLock.unlock()
            dataTask.cancel()
            return
        }
        buffer.append(data)
        stateLock.unlock()
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        stateLock.lock()
        guard !completed else {
            stateLock.unlock()
            return
        }
        completed = true
        let isTooLarge = tooLarge
        let statusError = earlyStatusError
        let data = buffer
        stateLock.unlock()

        if let rejected = rejectedRedirectURL {
            completion(.failure(.insecureURL(rejected)))
            return
        }
        if tooManyRedirects {
            completion(.failure(.network("重定向次数过多")))
            return
        }
        if let statusError = statusError {
            completion(.failure(statusError))
            return
        }
        if isTooLarge || data.count > maxBytes {
            completion(.failure(.tooLarge))
            return
        }
        if let error = error {
            completion(.failure(.network(SensitiveData.redact(error.localizedDescription))))
            return
        }
        guard let http = task.response as? HTTPURLResponse else {
            completion(.failure(.network("无效的 HTTP 响应")))
            return
        }
        guard http.statusCode == 200 else {
            completion(.failure(UpdateCheck.mapHTTPStatus(http.statusCode)))
            return
        }
        completion(.success((data: data, finalURL: http.url)))
    }
}

private final class PackageDownloadDelegate: UpdateRedirectDelegate, URLSessionDownloadDelegate {
    private let destinationDir: URL
    private let assetName: String
    private let expectedHash: String
    private let maxBytes: Int64
    private let progress: (Int?) -> Void
    private let completion: (Result<URL, UpdateError>) -> Void
    private let stateLock = NSLock()
    private var tooLarge = false
    private var earlyStatusError: UpdateError?
    private var lastReportedPercent: Int?
    private var reportedUnknownProgress = false
    private var downloadResult: Result<URL, UpdateError>?
    private var completed = false

    private var partURL: URL {
        destinationDir.appendingPathComponent(assetName + ".part")
    }

    private var finalURL: URL {
        destinationDir.appendingPathComponent(assetName)
    }

    init(
        allowLoopbackHTTP: Bool,
        destinationDir: URL,
        assetName: String,
        expectedHash: String,
        maxBytes: Int64,
        progress: @escaping (Int?) -> Void,
        completion: @escaping (Result<URL, UpdateError>) -> Void
    ) {
        self.destinationDir = destinationDir
        self.assetName = assetName
        self.expectedHash = expectedHash
        self.maxBytes = maxBytes
        self.progress = progress
        self.completion = completion
        super.init(allowLoopbackHTTP: allowLoopbackHTTP)
    }

    func urlSession(
        _ session: URLSession,
        downloadTask: URLSessionDownloadTask,
        didWriteData bytesWritten: Int64,
        totalBytesWritten: Int64,
        totalBytesExpectedToWrite: Int64
    ) {
        if let http = downloadTask.response as? HTTPURLResponse, http.statusCode != 200 {
            stateLock.lock()
            earlyStatusError = UpdateCheck.mapHTTPStatus(http.statusCode)
            stateLock.unlock()
            downloadTask.cancel()
            return
        }

        if totalBytesExpectedToWrite > maxBytes || totalBytesWritten > maxBytes {
            stateLock.lock()
            tooLarge = true
            stateLock.unlock()
            downloadTask.cancel()
            return
        }

        var eventToEmit: (shouldEmit: Bool, value: Int?) = (false, nil)
        stateLock.lock()
        if totalBytesExpectedToWrite > 0 {
            let pct = Int(min(100, max(0, (totalBytesWritten * 100) / totalBytesExpectedToWrite)))
            if lastReportedPercent != pct {
                lastReportedPercent = pct
                eventToEmit = (true, pct)
            }
        } else if !reportedUnknownProgress {
            reportedUnknownProgress = true
            eventToEmit = (true, nil)
        }
        stateLock.unlock()

        if eventToEmit.shouldEmit {
            progress(eventToEmit.value)
        }
    }

    func urlSession(
        _ session: URLSession,
        downloadTask: URLSessionDownloadTask,
        didFinishDownloadingTo location: URL
    ) {
        stateLock.lock()
        let alreadyAborted = tooLarge || earlyStatusError != nil
        stateLock.unlock()
        if alreadyAborted || rejectedRedirectURL != nil || tooManyRedirects {
            return
        }

        guard let http = downloadTask.response as? HTTPURLResponse else {
            setDownloadResult(.failure(.network("无效的 HTTP 响应")))
            return
        }
        guard http.statusCode == 200 else {
            setDownloadResult(.failure(UpdateCheck.mapHTTPStatus(http.statusCode)))
            return
        }
        if http.expectedContentLength > maxBytes {
            stateLock.lock()
            tooLarge = true
            stateLock.unlock()
            return
        }

        let fm = FileManager.default
        if let attrs = try? fm.attributesOfItem(atPath: location.path),
           let fileSize = (attrs[.size] as? NSNumber)?.int64Value,
           fileSize > maxBytes {
            stateLock.lock()
            tooLarge = true
            stateLock.unlock()
            return
        }

        do {
            try fm.createDirectory(at: destinationDir, withIntermediateDirectories: true)
            try? fm.removeItem(at: partURL)
            try fm.moveItem(at: location, to: partURL)
        } catch {
            try? fm.removeItem(at: partURL)
            setDownloadResult(.failure(.io(SensitiveData.redact(error.localizedDescription))))
            return
        }

        do {
            let actualHash = try UpdateCheck.sha256Hex(fileAt: partURL)
            guard actualHash == expectedHash else {
                try? fm.removeItem(at: partURL)
                setDownloadResult(.failure(.checksumMismatch))
                return
            }
            try? fm.removeItem(at: finalURL)
            try fm.moveItem(at: partURL, to: finalURL)
            setDownloadResult(.success(finalURL))
        } catch let err as UpdateError {
            try? fm.removeItem(at: partURL)
            setDownloadResult(.failure(err))
        } catch {
            try? fm.removeItem(at: partURL)
            setDownloadResult(.failure(.io(SensitiveData.redact(error.localizedDescription))))
        }
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        stateLock.lock()
        guard !completed else {
            stateLock.unlock()
            return
        }
        completed = true
        let isTooLarge = tooLarge
        let statusError = earlyStatusError
        let finished = downloadResult
        stateLock.unlock()

        let finalResult: Result<URL, UpdateError>
        if let rejected = rejectedRedirectURL {
            finalResult = .failure(.insecureURL(rejected))
        } else if tooManyRedirects {
            finalResult = .failure(.network("重定向次数过多"))
        } else if let statusError = statusError {
            finalResult = .failure(statusError)
        } else if isTooLarge {
            finalResult = .failure(.tooLarge)
        } else if let finished = finished {
            finalResult = finished
        } else if let error = error {
            finalResult = .failure(.network(SensitiveData.redact(error.localizedDescription)))
        } else {
            finalResult = .failure(.network("下载未完成"))
        }

        if case .failure = finalResult {
            try? FileManager.default.removeItem(at: partURL)
        }
        completion(finalResult)
    }

    private func setDownloadResult(_ result: Result<URL, UpdateError>) {
        stateLock.lock()
        downloadResult = result
        stateLock.unlock()
    }
}

enum UpdateCheck {
    static let defaultEndpoint = URL(
        string: "https://api.github.com/repos/westzhao13/go-for-buddy/releases/latest"
    )!
    static let defaultReleasesPageURL = URL(
        string: "https://github.com/westzhao13/go-for-buddy/releases/latest"
    )!
    static let apiEnvKey = "GOFORBUDDY_UPDATE_API"
    static let checksumsAssetName = "SHA256SUMS.txt"
    static let checkTimeout: TimeInterval = 15
    static let downloadTimeout: TimeInterval = 300
    static let maxReleaseBytes = 512 * 1024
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

    static func safeReleasePageURL(from url: URL?) -> URL {
        guard let url = url, isAllowed(url, allowLoopbackHTTP: false) else {
            return defaultReleasesPageURL
        }
        return url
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

    static func formatCLIResult(
        current: AppVersion,
        outcome: Result<UpdateCheckOutcome, UpdateError>
    ) -> (exitCode: Int32, message: String) {
        switch outcome {
        case .success(.available(let plan)):
            return (
                0,
                "当前 v\(current.description)，最新 v\(plan.release.version.description)：可升级（\(plan.asset.name)）"
            )
        case .success(.upToDate):
            return (0, "已是最新版本（v\(current.description)）")
        case .failure(let error):
            return (1, "检查更新失败：\(error)")
        }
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
        webFallbackLatestURL: URL = defaultReleasesPageURL,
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

        fetchBoundedResponse(
            request: request,
            allowLoopbackHTTP: allowLoopbackHTTP,
            maxBytes: maxReleaseBytes
        ) { result in
            let parsed = result.flatMap { parseRelease($0.data) }
            if case .failure(.rateLimited) = parsed,
               !allowLoopbackHTTP,
               url == defaultEndpoint {
                fetchLatestFromWeb(
                    latestURL: webFallbackLatestURL,
                    allowLoopbackHTTP: allowLoopbackHTTP,
                    completion: completion
                )
                return
            }
            completion(parsed)
        }
    }

    static func parseWebTag(data: Data, finalURL: URL?) -> (tag: String, version: AppVersion)? {
        if let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
           let tag = root["tag_name"] as? String,
           let version = AppVersion(tag) {
            return (tag: tag, version: version)
        }
        if let finalURL = finalURL {
            let comps = finalURL.pathComponents
            if let tagIdx = comps.firstIndex(of: "tag"),
               tagIdx > 0,
               comps[tagIdx - 1] == "releases",
               tagIdx + 1 < comps.count {
                let tag = comps[tagIdx + 1]
                if let version = AppVersion(tag) {
                    return (tag: tag, version: version)
                }
            }
        }
        return nil
    }

    static func parseExpandedAssets(html: String, tag: String, baseURL: URL) -> [ReleaseAsset] {
        let marker = "/releases/download/\(tag)/"
        guard let regex = try? NSRegularExpression(pattern: #"href="([^"]+)""#) else {
            return []
        }
        let range = NSRange(html.startIndex..., in: html)
        var seen = Set<String>()
        var assets: [ReleaseAsset] = []

        for match in regex.matches(in: html, range: range) {
            guard match.numberOfRanges > 1,
                  let hrefRange = Range(match.range(at: 1), in: html) else {
                continue
            }
            let href = String(html[hrefRange]).replacingOccurrences(of: "&amp;", with: "&")
            guard let resolved = URL(string: href, relativeTo: baseURL)?.absoluteURL else {
                continue
            }
            let path = resolved.path
            guard let markerRange = path.range(of: marker) else { continue }
            let remainder = String(path[markerRange.upperBound...])
            guard !remainder.isEmpty, !remainder.contains("/") else { continue }
            guard seen.insert(remainder).inserted else { continue }
            assets.append(ReleaseAsset(name: remainder, downloadURL: resolved, size: 0))
        }
        return assets
    }

    private static func fetchLatestFromWeb(
        latestURL: URL,
        allowLoopbackHTTP: Bool,
        completion: @escaping (Result<ReleaseInfo, UpdateError>) -> Void
    ) {
        guard isAllowed(latestURL, allowLoopbackHTTP: allowLoopbackHTTP) else {
            completion(.failure(.insecureURL(latestURL.absoluteString)))
            return
        }

        var latestReq = URLRequest(url: latestURL)
        latestReq.httpMethod = "GET"
        latestReq.timeoutInterval = checkTimeout
        latestReq.cachePolicy = .reloadIgnoringLocalCacheData
        latestReq.setValue("application/json", forHTTPHeaderField: "Accept")
        latestReq.setValue("GoForBuddy/\(Const.version)", forHTTPHeaderField: "User-Agent")

        fetchBoundedResponse(
            request: latestReq,
            allowLoopbackHTTP: allowLoopbackHTTP,
            maxBytes: maxReleaseBytes
        ) { latestRes in
            switch latestRes {
            case .failure(let error):
                completion(.failure(error))
            case .success(let payload):
                guard let parsedTag = parseWebTag(data: payload.data, finalURL: payload.finalURL) else {
                    completion(.failure(.decode))
                    return
                }
                let baseReleasesURL = latestURL.deletingLastPathComponent()
                let expandedURL = baseReleasesURL
                    .appendingPathComponent("expanded_assets")
                    .appendingPathComponent(parsedTag.tag)
                let htmlURL = baseReleasesURL
                    .appendingPathComponent("tag")
                    .appendingPathComponent(parsedTag.tag)

                guard isAllowed(expandedURL, allowLoopbackHTTP: allowLoopbackHTTP) else {
                    completion(.failure(.insecureURL(expandedURL.absoluteString)))
                    return
                }

                var assetsReq = URLRequest(url: expandedURL)
                assetsReq.httpMethod = "GET"
                assetsReq.timeoutInterval = checkTimeout
                assetsReq.cachePolicy = .reloadIgnoringLocalCacheData
                assetsReq.setValue("GoForBuddy/\(Const.version)", forHTTPHeaderField: "User-Agent")

                fetchBoundedResponse(
                    request: assetsReq,
                    allowLoopbackHTTP: allowLoopbackHTTP,
                    maxBytes: maxReleaseBytes
                ) { assetsRes in
                    switch assetsRes {
                    case .failure(let error):
                        completion(.failure(error))
                    case .success(let assetsPayload):
                        let html = String(data: assetsPayload.data, encoding: .utf8) ?? ""
                        let assets = parseExpandedAssets(
                            html: html,
                            tag: parsedTag.tag,
                            baseURL: expandedURL
                        )
                        completion(.success(ReleaseInfo(
                            tag: parsedTag.tag,
                            version: parsedTag.version,
                            notes: "",
                            htmlURL: htmlURL,
                            assets: assets
                        )))
                    }
                }
            }
        }
    }

    static func download(
        _ plan: UpdatePlan,
        into dir: URL,
        progress: @escaping (Int?) -> Void,
        completion: @escaping (Result<URL, UpdateError>) -> Void
    ) {
        download(
            plan,
            into: dir,
            allowLoopbackHTTP: allowLoopbackHTTP,
            maxPackageBytes: Int64(maxPackageBytes),
            progress: progress,
            completion: completion
        )
    }

    static func download(
        _ plan: UpdatePlan,
        into dir: URL,
        allowLoopbackHTTP: Bool,
        maxPackageBytes: Int64 = Int64(maxPackageBytes),
        progress: @escaping (Int?) -> Void,
        completion: @escaping (Result<URL, UpdateError>) -> Void
    ) {
        guard isAllowed(plan.checksums.downloadURL, allowLoopbackHTTP: allowLoopbackHTTP) else {
            completion(.failure(.insecureURL(plan.checksums.downloadURL.absoluteString)))
            return
        }
        guard isAllowed(plan.asset.downloadURL, allowLoopbackHTTP: allowLoopbackHTTP) else {
            completion(.failure(.insecureURL(plan.asset.downloadURL.absoluteString)))
            return
        }

        fetchChecksums(
            from: plan.checksums.downloadURL,
            allowLoopbackHTTP: allowLoopbackHTTP
        ) { checksumResult in
            switch checksumResult {
            case .failure(let error):
                completion(.failure(error))
            case .success(let data):
                guard let text = String(data: data, encoding: .utf8) else {
                    completion(.failure(.checksumMismatch))
                    return
                }
                let table = parseChecksums(text)
                guard let expectedHash = table[plan.asset.name] else {
                    completion(.failure(.checksumMismatch))
                    return
                }
                downloadPackage(
                    from: plan.asset.downloadURL,
                    assetName: plan.asset.name,
                    expectedHash: expectedHash,
                    into: dir,
                    allowLoopbackHTTP: allowLoopbackHTTP,
                    maxPackageBytes: maxPackageBytes,
                    progress: progress,
                    completion: completion
                )
            }
        }
    }

    fileprivate static func mapHTTPStatus(_ statusCode: Int) -> UpdateError {
        switch statusCode {
        case 403, 429:
            return .rateLimited
        case 404:
            return .noRelease
        default:
            return .http(statusCode)
        }
    }

    private static func makeSessionConfig(timeout: TimeInterval, url: URL) -> URLSessionConfiguration {
        let sessionConfig = URLSessionConfiguration.ephemeral
        sessionConfig.timeoutIntervalForRequest = timeout
        sessionConfig.timeoutIntervalForResource = timeout
        if let host = url.host?.lowercased(), host == "127.0.0.1" || host == "localhost" {
            sessionConfig.connectionProxyDictionary = [:]
        }
        if let protocolClasses = urlProtocolClasses {
            sessionConfig.protocolClasses = protocolClasses
        }
        return sessionConfig
    }

    private static func fetchBoundedData(
        request: URLRequest,
        allowLoopbackHTTP: Bool,
        maxBytes: Int,
        completion: @escaping (Result<Data, UpdateError>) -> Void
    ) {
        fetchBoundedResponse(
            request: request,
            allowLoopbackHTTP: allowLoopbackHTTP,
            maxBytes: maxBytes
        ) { result in
            completion(result.map(\.data))
        }
    }

    private static func fetchBoundedResponse(
        request: URLRequest,
        allowLoopbackHTTP: Bool,
        maxBytes: Int,
        completion: @escaping (Result<(data: Data, finalURL: URL?), UpdateError>) -> Void
    ) {
        guard let url = request.url else {
            completion(.failure(.insecureURL("")))
            return
        }
        let sessionConfig = makeSessionConfig(timeout: checkTimeout, url: url)
        let delegate = BoundedDataDelegate(
            allowLoopbackHTTP: allowLoopbackHTTP,
            maxBytes: maxBytes,
            completion: completion
        )
        let session = URLSession(configuration: sessionConfig, delegate: delegate, delegateQueue: nil)
        let task = session.dataTask(with: request)
        task.resume()
        session.finishTasksAndInvalidate()
    }

    private static func fetchChecksums(
        from url: URL,
        allowLoopbackHTTP: Bool,
        completion: @escaping (Result<Data, UpdateError>) -> Void
    ) {
        var request = URLRequest(url: url)
        request.httpMethod = "GET"
        request.timeoutInterval = checkTimeout
        request.cachePolicy = .reloadIgnoringLocalCacheData
        request.setValue("GoForBuddy/\(Const.version)", forHTTPHeaderField: "User-Agent")

        fetchBoundedData(
            request: request,
            allowLoopbackHTTP: allowLoopbackHTTP,
            maxBytes: maxChecksumsBytes,
            completion: completion
        )
    }

    private static func downloadPackage(
        from url: URL,
        assetName: String,
        expectedHash: String,
        into dir: URL,
        allowLoopbackHTTP: Bool,
        maxPackageBytes: Int64,
        progress: @escaping (Int?) -> Void,
        completion: @escaping (Result<URL, UpdateError>) -> Void
    ) {
        var request = URLRequest(url: url)
        request.httpMethod = "GET"
        request.timeoutInterval = downloadTimeout
        request.cachePolicy = .reloadIgnoringLocalCacheData
        request.setValue("GoForBuddy/\(Const.version)", forHTTPHeaderField: "User-Agent")

        let sessionConfig = makeSessionConfig(timeout: downloadTimeout, url: url)
        let delegate = PackageDownloadDelegate(
            allowLoopbackHTTP: allowLoopbackHTTP,
            destinationDir: dir,
            assetName: assetName,
            expectedHash: expectedHash,
            maxBytes: maxPackageBytes,
            progress: progress,
            completion: completion
        )
        let session = URLSession(configuration: sessionConfig, delegate: delegate, delegateQueue: nil)
        let task = session.downloadTask(with: request)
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
