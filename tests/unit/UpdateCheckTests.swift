import Foundation

enum UpdateCheckTests {
    static func run() {
        let fixtures = loadFixtures()
        testVersionCompare(fixtures)
        testInvalidVersions(fixtures)
        testParseRelease(fixtures)
        testPrereleaseAndDraftRejected(fixtures)
        testExpectedAssetNames(fixtures)
        testEvaluateAvailable(fixtures)
        testEvaluateUpToDate(fixtures)
        testEvaluateUpToDateIgnoresMissingAsset(fixtures)
        testEvaluateMissingAsset(fixtures)
        testChecksums(fixtures)
        testSha256OfABC()
        testAllowedURLs(fixtures)
        testMenuTitles()
        testPromptTruncation()
        testFetchLatestHeadersAndStatusMapping(fixtures)
        testFetchLatestRejectsInsecureRedirects(fixtures)
        testFetchLatestRejectsInsecureInitialURL()
        testFetchLatestRedactsNetworkError()
    }

    private static func fixtureURL() -> URL {
        URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("tests/contracts/update_fixtures.json")
    }

    private static func loadFixtures() -> [String: Any] {
        let data = try! Data(contentsOf: fixtureURL())
        return try! JSONSerialization.jsonObject(with: data) as! [String: Any]
    }

    private static func fixtureReleaseData(_ fixtures: [String: Any], mutating: ((inout [String: Any]) -> Void)? = nil) -> Data {
        var release = fixtures["release"] as! [String: Any]
        mutating?(&release)
        return try! JSONSerialization.data(withJSONObject: release)
    }

    private static func testVersionCompare(_ fixtures: [String: Any]) {
        let cases = fixtures["versionCompare"] as! [[String: Any]]
        for item in cases {
            let aText = item["a"] as! String
            let bText = item["b"] as! String
            let expectedOrder = item["order"] as! Int
            guard let a = AppVersion(aText), let b = AppVersion(bText) else {
                Assert.isTrue(false, "合法版本解析失败：\(aText) vs \(bText)")
                continue
            }
            let actualOrder: Int
            if a < b {
                actualOrder = -1
            } else if a > b {
                actualOrder = 1
            } else {
                actualOrder = 0
            }
            Assert.eq(actualOrder, expectedOrder, "版本比较 \(aText) vs \(bText)")
        }
        Assert.eq(AppVersion("v0.5.0")?.description, "0.5.0", "AppVersion description 不带 v 前缀")
    }

    private static func testInvalidVersions(_ fixtures: [String: Any]) {
        let invalid = fixtures["invalidVersions"] as! [String]
        for raw in invalid {
            Assert.isTrue(AppVersion(raw) == nil, "应拒绝非法版本：\(raw)")
        }
        Assert.isTrue(AppVersion("+1.0.0") == nil, "应拒绝带符号版本号")
        Assert.isTrue(AppVersion(" 1.0.0") == nil, "应拒绝带空白版本号")
    }

    private static func testParseRelease(_ fixtures: [String: Any]) {
        let data = fixtureReleaseData(fixtures)
        switch UpdateCheck.parseRelease(data) {
        case .success(let info):
            Assert.eq(info.tag, "v0.5.0", "release tag")
            Assert.eq(info.version, AppVersion("0.5.0")!, "release version")
            Assert.eq(info.assets.count, 3, "release assets 数量")
            Assert.eq(
                info.htmlURL?.absoluteString,
                "https://github.com/westzhao13/go-for-buddy/releases/tag/v0.5.0",
                "release htmlURL"
            )
            Assert.isTrue(info.notes.contains("更新内容"), "release notes 解析")
        case .failure(let error):
            Assert.isTrue(false, "parseRelease 不应失败：\(error)")
        }
    }

    private static func testPrereleaseAndDraftRejected(_ fixtures: [String: Any]) {
        let draftData = fixtureReleaseData(fixtures) { $0["draft"] = true }
        switch UpdateCheck.parseRelease(draftData) {
        case .failure(.notEligible):
            break
        default:
            Assert.isTrue(false, "draft 应返回 notEligible")
        }

        let prereleaseData = fixtureReleaseData(fixtures) { $0["prerelease"] = true }
        switch UpdateCheck.parseRelease(prereleaseData) {
        case .failure(.notEligible):
            break
        default:
            Assert.isTrue(false, "prerelease 应返回 notEligible")
        }
    }

    private static func testExpectedAssetNames(_ fixtures: [String: Any]) {
        let expected = fixtures["expectedAssets"] as! [String: String]
        let version = AppVersion("0.5.0")!
        Assert.eq(
            UpdateCheck.expectedAssetName(version: version, arch: "arm64"),
            expected["macos-arm64"]!,
            "macos-arm64 资产名"
        )
        Assert.eq(
            UpdateCheck.expectedAssetName(version: version, arch: "x86_64"),
            expected["macos-x86_64"]!,
            "macos-x86_64 资产名"
        )
    }

    private static func testEvaluateAvailable(_ fixtures: [String: Any]) {
        guard case .success(let release) = UpdateCheck.parseRelease(fixtureReleaseData(fixtures)) else {
            Assert.isTrue(false, "fixture release 解析失败")
            return
        }
        switch UpdateCheck.evaluate(current: AppVersion("0.4.2")!, release: release, arch: "arm64") {
        case .success(.available(let plan)):
            Assert.eq(plan.asset.name, "GoForBuddy-0.5.0-arm64.dmg", "匹配 arm64 dmg")
            Assert.eq(plan.checksums.name, "SHA256SUMS.txt", "匹配 SHA256SUMS.txt")
        default:
            Assert.isTrue(false, "0.4.2 -> 0.5.0 arm64 应返回 available")
        }
    }

    private static func testEvaluateUpToDate(_ fixtures: [String: Any]) {
        guard case .success(let release) = UpdateCheck.parseRelease(fixtureReleaseData(fixtures)) else {
            Assert.isTrue(false, "fixture release 解析失败")
            return
        }
        for currentText in ["0.5.0", "0.6.0"] {
            switch UpdateCheck.evaluate(current: AppVersion(currentText)!, release: release, arch: "arm64") {
            case .success(.upToDate(let latest)):
                Assert.eq(latest, AppVersion("0.5.0")!, "\(currentText) 应判为最新")
            default:
                Assert.isTrue(false, "\(currentText) 应返回 upToDate")
            }
        }
    }

    private static func testEvaluateUpToDateIgnoresMissingAsset(_ fixtures: [String: Any]) {
        guard case .success(let release) = UpdateCheck.parseRelease(fixtureReleaseData(fixtures)) else {
            Assert.isTrue(false, "fixture release 解析失败")
            return
        }
        // fixture 中没有 x86_64 资产，但当前已是 0.5.0，必须先比版本再查资产
        switch UpdateCheck.evaluate(current: AppVersion("0.5.0")!, release: release, arch: "x86_64") {
        case .success(.upToDate(let latest)):
            Assert.eq(latest, AppVersion("0.5.0")!, "已是最新版时缺本机资产仍判最新")
        default:
            Assert.isTrue(false, "当前 0.5.0 且缺 x86_64 资产应返回 upToDate")
        }
    }

    private static func testEvaluateMissingAsset(_ fixtures: [String: Any]) {
        guard case .success(let release) = UpdateCheck.parseRelease(fixtureReleaseData(fixtures)) else {
            Assert.isTrue(false, "fixture release 解析失败")
            return
        }
        switch UpdateCheck.evaluate(current: AppVersion("0.4.2")!, release: release, arch: "x86_64") {
        case .failure(.missingAsset):
            break
        default:
            Assert.isTrue(false, "0.4.2 且缺 x86_64 资产应返回 missingAsset")
        }

        // 缺少 SHA256SUMS.txt 也应返回 missingAsset
        let noChecksumsData = fixtureReleaseData(fixtures) { rel in
            let assets = (rel["assets"] as! [[String: Any]]).filter { ($0["name"] as? String) != "SHA256SUMS.txt" }
            rel["assets"] = assets
        }
        guard case .success(let releaseNoSums) = UpdateCheck.parseRelease(noChecksumsData) else {
            Assert.isTrue(false, "解析无 checksums release 失败")
            return
        }
        switch UpdateCheck.evaluate(current: AppVersion("0.4.2")!, release: releaseNoSums, arch: "arm64") {
        case .failure(.missingAsset):
            break
        default:
            Assert.isTrue(false, "缺少 SHA256SUMS.txt 应返回 missingAsset")
        }
    }

    private static func testChecksums(_ fixtures: [String: Any]) {
        let checksums = fixtures["checksums"] as! [String: Any]
        let text = checksums["text"] as! String
        let expected = checksums["expected"] as! [String: String]
        let parsed = UpdateCheck.parseChecksums(text)
        Assert.eq(parsed, expected, "解析 SHA256SUMS.txt 应匹配契约")
    }

    private static func testSha256OfABC() {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-sha256-\(UUID().uuidString)")
        try! FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let file = dir.appendingPathComponent("abc.txt")
        try! Data("abc".utf8).write(to: file)
        let digest = try! UpdateCheck.sha256Hex(fileAt: file)
        Assert.eq(
            digest,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            "abc 的 SHA-256 应匹配标准向量"
        )
    }

    private static func testAllowedURLs(_ fixtures: [String: Any]) {
        let urls = fixtures["urls"] as! [String: [String]]

        for raw in urls["prodAllowed"]! {
            let allowed = URL(string: raw).map { UpdateCheck.isAllowed($0, allowLoopbackHTTP: false) } ?? false
            Assert.isTrue(allowed, "生产模式应允许 URL：\(raw)")
        }
        for raw in urls["prodRejected"]! {
            let allowed = URL(string: raw).map { UpdateCheck.isAllowed($0, allowLoopbackHTTP: false) } ?? false
            Assert.isFalse(allowed, "生产模式应拒绝 URL：\(raw)")
        }
        for raw in urls["overrideAllowed"]! {
            let allowed = URL(string: raw).map { UpdateCheck.isAllowed($0, allowLoopbackHTTP: true) } ?? false
            Assert.isTrue(allowed, "覆盖模式应允许 URL：\(raw)")
        }
        for raw in urls["overrideRejected"]! {
            let allowed = URL(string: raw).map { UpdateCheck.isAllowed($0, allowLoopbackHTTP: true) } ?? false
            Assert.isFalse(allowed, "覆盖模式应拒绝 URL：\(raw)")
        }
    }

    private static func testMenuTitles() {
        let cases: [(UpdateMenuState, String, Bool)] = [
            (.idle, "检查更新…", true),
            (.checking, "正在检查更新…", false),
            (.available("0.5.0"), "立即升级到 v0.5.0…", true),
            (.downloading(42), "下载更新 42%…", false),
            (.downloading(nil), "下载更新…", false),
            (.installing, "正在安装更新…", false),
        ]
        for (state, title, enabled) in cases {
            Assert.eq(state.title, title, "菜单文案 \(state)")
            Assert.eq(state.isEnabled, enabled, "菜单可点状态 \(state)")
        }
    }

    private static func testPromptTruncation() {
        let intro = "升级会重启 Go for Buddy，代理会短暂中断；API Key、配置和缓存保留。"

        // 1. 超过 600 字符截断
        let longSingleLine = String(repeating: "测", count: 700)
        let charPrompt = UpdateCheck.promptText(version: "0.5.0", notes: longSingleLine)
        Assert.eq(charPrompt.title, "升级到 v0.5.0？", "确认框标题")
        Assert.isTrue(charPrompt.body.hasPrefix(intro), "确认框首段固定文案")
        let charNotes = String(charPrompt.body.dropFirst(intro.count)).trimmingCharacters(in: .whitespacesAndNewlines)
        Assert.eq(charNotes, String(repeating: "测", count: 600) + "…", "超过 600 字符应截断并补省略号")

        // 2. 超过 12 行截断（总字符数远小于 600）
        let manyLines = (1...20).map { "- 项目\($0)" }.joined(separator: "\n")
        let linePrompt = UpdateCheck.promptText(version: "0.5.0", notes: manyLines)
        Assert.isTrue(linePrompt.body.hasPrefix(intro), "多行确认框首段固定文案")
        let lineNotes = String(linePrompt.body.dropFirst(intro.count)).trimmingCharacters(in: .whitespacesAndNewlines)
        let expected12 = (1...12).map { "- 项目\($0)" }.joined(separator: "\n") + "…"
        Assert.eq(lineNotes, expected12, "超过 12 行应截断到 12 行并补省略号")
        Assert.eq(lineNotes.components(separatedBy: "\n").count, 12, "截断后行数不超过 12")

        // 3. 空发布说明仅展示首段
        let emptyPrompt = UpdateCheck.promptText(version: "0.5.0", notes: "   \n  ")
        Assert.eq(emptyPrompt.body, intro, "空 notes 时正文仅包含首段")
    }

    private static func syncFetch(
        from url: URL,
        allowLoopbackHTTP: Bool
    ) -> Result<ReleaseInfo, UpdateError> {
        let sem = DispatchSemaphore(value: 0)
        var captured: Result<ReleaseInfo, UpdateError> = .failure(.network("timeout"))
        UpdateCheck.fetchLatest(from: url, allowLoopbackHTTP: allowLoopbackHTTP) { result in
            captured = result
            sem.signal()
        }
        _ = sem.wait(timeout: .now() + 5)
        return captured
    }

    private static func withStubProtocol(_ body: () -> Void) {
        UpdateCheck.urlProtocolClasses = [UpdateStubURLProtocol.self]
        UpdateStubURLProtocol.lock.lock()
        UpdateStubURLProtocol.recordedRequests = []
        UpdateStubURLProtocol.handler = nil
        UpdateStubURLProtocol.lock.unlock()
        defer {
            UpdateCheck.urlProtocolClasses = nil
            UpdateStubURLProtocol.lock.lock()
            UpdateStubURLProtocol.recordedRequests = []
            UpdateStubURLProtocol.handler = nil
            UpdateStubURLProtocol.lock.unlock()
        }
        body()
    }

    private static func testFetchLatestHeadersAndStatusMapping(_ fixtures: [String: Any]) {
        withStubProtocol {
            let releaseData = fixtureReleaseData(fixtures)
            UpdateStubURLProtocol.handler = { _ in .data(status: 200, body: releaseData) }

            let result = syncFetch(from: UpdateCheck.defaultEndpoint, allowLoopbackHTTP: false)
            switch result {
            case .success(let info):
                Assert.eq(info.version, AppVersion("0.5.0")!, "fetchLatest 成功解析 release")
            case .failure(let err):
                Assert.isTrue(false, "fetchLatest 200 不应失败：\(err)")
            }

            let req = UpdateStubURLProtocol.recordedRequests.first
            Assert.eq(
                req?.value(forHTTPHeaderField: "Accept"),
                "application/vnd.github+json",
                "fetchLatest Accept 请求头"
            )
            Assert.eq(
                req?.value(forHTTPHeaderField: "User-Agent"),
                "GoForBuddy/\(Const.version)",
                "fetchLatest User-Agent 请求头"
            )

            for status in [403, 429] {
                UpdateStubURLProtocol.handler = { _ in .data(status: status, body: Data()) }
                let r = syncFetch(from: UpdateCheck.defaultEndpoint, allowLoopbackHTTP: false)
                Assert.eq(r, .failure(.rateLimited), "HTTP \(status) 应映射为 rateLimited")
            }

            UpdateStubURLProtocol.handler = { _ in .data(status: 404, body: Data()) }
            let r404 = syncFetch(from: UpdateCheck.defaultEndpoint, allowLoopbackHTTP: false)
            Assert.eq(r404, .failure(.noRelease), "HTTP 404 应映射为 noRelease")

            UpdateStubURLProtocol.handler = { _ in .data(status: 502, body: Data()) }
            let r502 = syncFetch(from: UpdateCheck.defaultEndpoint, allowLoopbackHTTP: false)
            Assert.eq(r502, .failure(.http(502)), "HTTP 502 应映射为 http(502)")
        }
    }

    private static func testFetchLatestRejectsInsecureRedirects(_ fixtures: [String: Any]) {
        withStubProtocol {
            // 1. 即使在覆盖模式，https -> http://127.0.0.1 降级也必须拦截
            let httpsURL = URL(string: "https://api.github.com/repos/westzhao13/go-for-buddy/releases/latest")!
            let downgradeTarget = URL(string: "http://127.0.0.1:9000/releases/latest")!
            UpdateStubURLProtocol.handler = { req in
                if req.url == httpsURL {
                    return .redirect(status: 302, location: downgradeTarget)
                }
                return .data(status: 200, body: fixtureReleaseData(fixtures))
            }
            let downgraded = syncFetch(from: httpsURL, allowLoopbackHTTP: true)
            switch downgraded {
            case .failure(.insecureURL(let target)):
                Assert.eq(target, downgradeTarget.absoluteString, "https -> http 降级应返回 insecureURL")
            default:
                Assert.isTrue(false, "https -> http 降级应被拒绝，实际：\(downgraded)")
            }
            Assert.eq(UpdateStubURLProtocol.recordedRequests.count, 1, "降级重定向不应发出第二跳请求")

            // 2. 覆盖模式下 http://127.0.0.1 重定向到 http://example.com 必须拦截
            UpdateStubURLProtocol.recordedRequests = []
            let loopbackURL = URL(string: "http://127.0.0.1:9000/releases/redirect")!
            let evilTarget = URL(string: "http://example.com/evil.json")!
            UpdateStubURLProtocol.handler = { req in
                if req.url == loopbackURL {
                    return .redirect(status: 302, location: evilTarget)
                }
                return .data(status: 200, body: fixtureReleaseData(fixtures))
            }
            let disallowed = syncFetch(from: loopbackURL, allowLoopbackHTTP: true)
            switch disallowed {
            case .failure(.insecureURL(let target)):
                Assert.eq(target, evilTarget.absoluteString, "未授权主机重定向应返回 insecureURL")
            default:
                Assert.isTrue(false, "未授权主机重定向应被拒绝，实际：\(disallowed)")
            }
            Assert.eq(UpdateStubURLProtocol.recordedRequests.count, 1, "未授权主机重定向不应发出第二跳请求")

            // 3. 生产模式下合法 https -> https://objects.githubusercontent.com 应允许
            UpdateStubURLProtocol.recordedRequests = []
            let allowedTarget = URL(string: "https://objects.githubusercontent.com/releases/latest")!
            let releaseData = fixtureReleaseData(fixtures)
            UpdateStubURLProtocol.handler = { req in
                if req.url == httpsURL {
                    return .redirect(status: 302, location: allowedTarget)
                }
                return .data(status: 200, body: releaseData)
            }
            let allowed = syncFetch(from: httpsURL, allowLoopbackHTTP: false)
            switch allowed {
            case .success(let info):
                Assert.eq(info.version, AppVersion("0.5.0")!, "合法 HTTPS 重定向应成功")
            default:
                Assert.isTrue(false, "合法 HTTPS 重定向不应失败，实际：\(allowed)")
            }
            Assert.eq(UpdateStubURLProtocol.recordedRequests.count, 2, "合法重定向应完成第二跳请求")
        }
    }

    private static func testFetchLatestRejectsInsecureInitialURL() {
        withStubProtocol {
            let badURL = URL(string: "http://example.com/releases/latest")!
            let result = syncFetch(from: badURL, allowLoopbackHTTP: true)
            switch result {
            case .failure(.insecureURL(let target)):
                Assert.eq(target, badURL.absoluteString, "非法初始 URL 应直接返回 insecureURL")
            default:
                Assert.isTrue(false, "非法初始 URL 应被拒绝，实际：\(result)")
            }
            Assert.eq(UpdateStubURLProtocol.recordedRequests.count, 0, "非法初始 URL 不应发出网络请求")
        }
    }

    private static func testFetchLatestRedactsNetworkError() {
        withStubProtocol {
            let err = NSError(
                domain: NSURLErrorDomain,
                code: NSURLErrorCannotConnectToHost,
                userInfo: [
                    NSLocalizedDescriptionKey: "连接失败 Bearer secret-token-1234567890"
                ]
            )
            UpdateStubURLProtocol.handler = { _ in .error(err) }
            let result = syncFetch(from: UpdateCheck.defaultEndpoint, allowLoopbackHTTP: false)
            switch result {
            case .failure(let updateError):
                let text = updateError.description
                Assert.isFalse(text.contains("secret-token-1234567890"), "网络错误应脱敏 Bearer token")
                Assert.isTrue(text.contains("Bearer <redacted>"), "网络错误应包含脱敏标记")
            case .success:
                Assert.isTrue(false, "模拟网络错误不应成功")
            }
        }
    }
}

private final class UpdateStubURLProtocol: URLProtocol {
    enum StubResponse {
        case data(status: Int, body: Data)
        case redirect(status: Int, location: URL)
        case error(Error)
    }

    static let lock = NSLock()
    static var handler: ((URLRequest) -> StubResponse)?
    static var recordedRequests: [URLRequest] = []

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        Self.lock.lock()
        Self.recordedRequests.append(request)
        let currentHandler = Self.handler
        Self.lock.unlock()

        guard let url = request.url, let currentHandler = currentHandler else {
            client?.urlProtocol(self, didFailWithError: URLError(.badURL))
            return
        }

        switch currentHandler(request) {
        case .data(let status, let body):
            let response = HTTPURLResponse(
                url: url,
                statusCode: status,
                httpVersion: "HTTP/1.1",
                headerFields: ["Content-Type": "application/json"]
            )!
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: body)
            client?.urlProtocolDidFinishLoading(self)
        case .redirect(let status, let location):
            let response = HTTPURLResponse(
                url: url,
                statusCode: status,
                httpVersion: "HTTP/1.1",
                headerFields: ["Location": location.absoluteString]
            )!
            var nextRequest = URLRequest(url: location)
            nextRequest.httpMethod = request.httpMethod
            client?.urlProtocol(self, wasRedirectedTo: nextRequest, redirectResponse: response)
        case .error(let err):
            client?.urlProtocol(self, didFailWithError: err)
        }
    }

    override func stopLoading() {}
}
