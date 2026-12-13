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
        testSafeReleasePageURL()
        testMenuTitles()
        testPromptTruncation()
        testFormatCLIResult()
        testFetchLatestHeadersAndStatusMapping(fixtures)
        testFetchLatestRejectsInsecureRedirects(fixtures)
        testFetchLatestRejectsInsecureInitialURL()
        testFetchLatestRedactsNetworkError()
        testFetchLatestRejectsOversizedBody()
        testWebFallbackParsing()
        testFetchLatestFallsBackToWebOnRateLimit(fixtures)
        testDownloadVerifiedSuccessAndThrottledProgress()
        testDownloadChecksumMismatchDeletesPartAndMissingHashSkipsPackage()
        testDownloadRejectsOversizedChecksumsAndPackage()
        testDownloadRejectsNon200StatusAndRedirects()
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

    private static func testSafeReleasePageURL() {
        let fallback = URL(string: "https://github.com/westzhao13/go-for-buddy/releases/latest")!
        let validRelease = URL(string: "https://github.com/westzhao13/go-for-buddy/releases/tag/v0.5.0")!

        Assert.eq(
            UpdateCheck.safeReleasePageURL(from: validRelease),
            validRelease,
            "合法 GitHub HTTPS 发布页应原样返回"
        )
        Assert.eq(
            UpdateCheck.safeReleasePageURL(from: nil),
            fallback,
            "nil htmlURL 应回退到官方 Releases 页面"
        )
        for bad in [
            "file:///Applications/Calculator.app",
            "http://github.com/westzhao13/go-for-buddy/releases/tag/v0.5.0",
            "http://127.0.0.1:8080/releases",
            "https://evil.example.com/releases/tag/v0.5.0",
        ] {
            let url = URL(string: bad)!
            Assert.eq(
                UpdateCheck.safeReleasePageURL(from: url),
                fallback,
                "非法或非官方 htmlURL 应回退：\(bad)"
            )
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

    private static func testFormatCLIResult() {
        let current = AppVersion("0.4.2")!
        let plan = makeTestPlan()

        let available = UpdateCheck.formatCLIResult(current: current, outcome: .success(.available(plan)))
        Assert.eq(available.exitCode, Int32(0), "有可用更新时退出码应为 0")
        Assert.eq(
            available.message,
            "当前 v0.4.2，最新 v0.5.0：可升级（GoForBuddy-0.5.0-arm64.dmg）",
            "有可用更新时输出格式"
        )

        let upToDate = UpdateCheck.formatCLIResult(
            current: current,
            outcome: .success(.upToDate(latest: current))
        )
        Assert.eq(upToDate.exitCode, Int32(0), "已是最新版本时退出码应为 0")
        Assert.eq(upToDate.message, "已是最新版本（v0.4.2）", "已是最新版本时输出格式")

        let failed = UpdateCheck.formatCLIResult(
            current: current,
            outcome: .failure(.rateLimited)
        )
        Assert.eq(failed.exitCode, Int32(1), "检查更新失败时退出码应为 1")
        Assert.eq(failed.message, "检查更新失败：GitHub 接口限流，请稍后再试", "失败输出格式")

        let insecure = UpdateCheck.formatCLIResult(
            current: current,
            outcome: .failure(.insecureURL("http://example.com/latest?token=supersecret123456"))
        )
        Assert.eq(insecure.exitCode, Int32(1), "不安全地址退出码应为 1")
        Assert.isFalse(insecure.message.contains("supersecret123456"), "CLI 失败输出应对 URL 脱敏")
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

    private static func testFetchLatestRejectsOversizedBody() {
        withStubProtocol {
            // 1. 已知 Content-Length 超出 maxReleaseBytes
            UpdateStubURLProtocol.handler = { _ in
                .streamed(
                    status: 200,
                    headers: ["Content-Length": "\(UpdateCheck.maxReleaseBytes + 1)"],
                    chunks: [Data("{\"tag_name\":\"v0.5.0\"}".utf8)]
                )
            }
            let knownLarge = syncFetch(from: UpdateCheck.defaultEndpoint, allowLoopbackHTTP: false)
            Assert.eq(knownLarge, .failure(.tooLarge), "fetchLatest 已知 Content-Length 超限应返回 tooLarge")

            // 2. chunked 无 Content-Length，实际接收字节超过 maxReleaseBytes
            let chunk = Data(repeating: 0x20, count: 128 * 1024)
            let chunks = [chunk, chunk, chunk, chunk, Data([0x20])]
            UpdateStubURLProtocol.handler = { _ in
                .streamed(status: 200, headers: [:], chunks: chunks)
            }
            let streamedLarge = syncFetch(from: UpdateCheck.defaultEndpoint, allowLoopbackHTTP: false)
            Assert.eq(streamedLarge, .failure(.tooLarge), "fetchLatest 流式字节超限应返回 tooLarge")
        }
    }

    private static func makeTestPlan(
        assetURL: URL = URL(string: "https://github.com/westzhao13/go-for-buddy/releases/download/v0.5.0/GoForBuddy-0.5.0-arm64.dmg")!,
        checksumsURL: URL = URL(string: "https://github.com/westzhao13/go-for-buddy/releases/download/v0.5.0/SHA256SUMS.txt")!,
        assetName: String = "GoForBuddy-0.5.0-arm64.dmg"
    ) -> UpdatePlan {
        let asset = ReleaseAsset(name: assetName, downloadURL: assetURL, size: 1000)
        let checksums = ReleaseAsset(name: "SHA256SUMS.txt", downloadURL: checksumsURL, size: 120)
        let release = ReleaseInfo(
            tag: "v0.5.0",
            version: AppVersion("0.5.0")!,
            notes: "notes",
            htmlURL: URL(string: "https://github.com/westzhao13/go-for-buddy/releases/tag/v0.5.0"),
            assets: [asset, checksums]
        )
        return UpdatePlan(release: release, asset: asset, checksums: checksums)
    }

    private static func syncDownload(
        _ plan: UpdatePlan,
        into dir: URL,
        allowLoopbackHTTP: Bool = false,
        maxPackageBytes: Int64 = Int64(UpdateCheck.maxPackageBytes)
    ) -> (result: Result<URL, UpdateError>, progressEvents: [Int?]) {
        let sem = DispatchSemaphore(value: 0)
        let lock = NSLock()
        var progressEvents: [Int?] = []
        var captured: Result<URL, UpdateError> = .failure(.network("timeout"))
        UpdateCheck.download(
            plan,
            into: dir,
            allowLoopbackHTTP: allowLoopbackHTTP,
            maxPackageBytes: maxPackageBytes,
            progress: { value in
                lock.lock()
                progressEvents.append(value)
                lock.unlock()
            },
            completion: { result in
                captured = result
                sem.signal()
            }
        )
        _ = sem.wait(timeout: .now() + 5)
        return (captured, progressEvents)
    }

    private static func testDownloadVerifiedSuccessAndThrottledProgress() {
        withStubProtocol {
            let dir = FileManager.default.temporaryDirectory
                .appendingPathComponent("goforbuddy-dl-ok-\(UUID().uuidString)")
            try! FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            defer { try? FileManager.default.removeItem(at: dir) }

            let payload = Data((0..<1000).map { UInt8($0 % 251) })
            let tmpHashFile = dir.appendingPathComponent("ref.bin")
            try! payload.write(to: tmpHashFile)
            let expectedHash = try! UpdateCheck.sha256Hex(fileAt: tmpHashFile)
            try? FileManager.default.removeItem(at: tmpHashFile)

            let plan = makeTestPlan()
            let checksumsText = "\(expectedHash)  \(plan.asset.name)\n"
            // 拆成 200 个 5 字节块（每块 0.5%），验证进度节流（相邻百分比至少变化 1%）
            var chunks: [Data] = []
            for offset in stride(from: 0, to: payload.count, by: 5) {
                chunks.append(payload[offset..<min(offset + 5, payload.count)])
            }

            UpdateStubURLProtocol.handler = { req in
                if req.url == plan.checksums.downloadURL {
                    return .data(status: 200, body: Data(checksumsText.utf8))
                }
                if req.url == plan.asset.downloadURL {
                    return .streamed(
                        status: 200,
                        headers: ["Content-Length": "\(payload.count)"],
                        chunks: chunks
                    )
                }
                return .data(status: 404, body: Data())
            }

            let (result, events) = syncDownload(plan, into: dir)
            switch result {
            case .success(let fileURL):
                Assert.eq(fileURL.lastPathComponent, plan.asset.name, "下载完成后文件名正确")
                Assert.eq(try? Data(contentsOf: fileURL), payload, "下载内容与原始字节一致")
                let partURL = dir.appendingPathComponent(plan.asset.name + ".part")
                Assert.isFalse(FileManager.default.fileExists(atPath: partURL.path), "成功后不应残留 .part")
            case .failure(let error):
                Assert.isTrue(false, "合法下载不应失败：\(error)")
            }

            let percents = events.compactMap { $0 }
            Assert.isTrue(!percents.isEmpty, "应至少回调一次百分比进度")
            Assert.isTrue(percents.count <= 101, "节流后进度回调不应超过 101 次，实际 \(percents.count)")
            for i in 1..<percents.count {
                Assert.isTrue(percents[i] - percents[i - 1] >= 1, "相邻进度回调应至少增长 1%")
            }
            Assert.eq(percents.last, 100, "最终进度应达到 100%")

            // 未知总大小（无 Content-Length）时，nil 进度最多回调一次
            let unknownDir = FileManager.default.temporaryDirectory
                .appendingPathComponent("goforbuddy-dl-unknown-\(UUID().uuidString)")
            try! FileManager.default.createDirectory(at: unknownDir, withIntermediateDirectories: true)
            defer { try? FileManager.default.removeItem(at: unknownDir) }

            UpdateStubURLProtocol.handler = { req in
                if req.url == plan.checksums.downloadURL {
                    return .data(status: 200, body: Data(checksumsText.utf8))
                }
                return .streamed(status: 200, headers: [:], chunks: chunks)
            }
            let (unknownResult, unknownEvents) = syncDownload(plan, into: unknownDir)
            if case .failure(let err) = unknownResult {
                Assert.isTrue(false, "未知长度下载不应失败：\(err)")
            }
            let nilCount = unknownEvents.filter { $0 == nil }.count
            Assert.isTrue(nilCount <= 1, "未知总大小时 nil 进度最多回调一次，实际 \(nilCount)")
        }
    }

    private static func testDownloadChecksumMismatchDeletesPartAndMissingHashSkipsPackage() {
        withStubProtocol {
            let dir = FileManager.default.temporaryDirectory
                .appendingPathComponent("goforbuddy-dl-badsum-\(UUID().uuidString)")
            try! FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            defer { try? FileManager.default.removeItem(at: dir) }

            let plan = makeTestPlan()
            let wrongHash = String(repeating: "0", count: 64)
            let checksumsText = "\(wrongHash)  \(plan.asset.name)\n"
            UpdateStubURLProtocol.handler = { req in
                if req.url == plan.checksums.downloadURL {
                    return .data(status: 200, body: Data(checksumsText.utf8))
                }
                return .data(status: 200, body: Data("tampered-dmg-bytes".utf8))
            }

            let (mismatchResult, _) = syncDownload(plan, into: dir)
            Assert.eq(mismatchResult, .failure(.checksumMismatch), "SHA-256 不匹配应返回 checksumMismatch")
            Assert.isFalse(
                FileManager.default.fileExists(atPath: dir.appendingPathComponent(plan.asset.name + ".part").path),
                "校验失败应删除 .part"
            )
            Assert.isFalse(
                FileManager.default.fileExists(atPath: dir.appendingPathComponent(plan.asset.name).path),
                "校验失败不应生成最终文件"
            )

            // SHA256SUMS.txt 中缺少目标资产条目时，应在下载安装包前直接失败
            UpdateStubURLProtocol.recordedRequests = []
            let otherHash = String(repeating: "a", count: 64)
            UpdateStubURLProtocol.handler = { req in
                if req.url == plan.checksums.downloadURL {
                    return .data(status: 200, body: Data("\(otherHash)  other.dmg\n".utf8))
                }
                return .data(status: 200, body: Data("should-not-download".utf8))
            }
            let (missingEntryResult, _) = syncDownload(plan, into: dir)
            Assert.eq(missingEntryResult, .failure(.checksumMismatch), "校验清单缺少目标条目应失败")
            Assert.eq(UpdateStubURLProtocol.recordedRequests.count, 1, "校验清单缺条目不应发起安装包下载请求")
        }
    }

    private static func testDownloadRejectsOversizedChecksumsAndPackage() {
        withStubProtocol {
            let dir = FileManager.default.temporaryDirectory
                .appendingPathComponent("goforbuddy-dl-large-\(UUID().uuidString)")
            try! FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            defer { try? FileManager.default.removeItem(at: dir) }

            let plan = makeTestPlan()
            let validHash = String(repeating: "b", count: 64)
            let checksumsText = "\(validHash)  \(plan.asset.name)\n"

            // 1. 校验清单超过 64 KB（chunked 无 Content-Length）
            let oversizedSums = Data(repeating: 0x41, count: UpdateCheck.maxChecksumsBytes + 1)
            UpdateStubURLProtocol.recordedRequests = []
            UpdateStubURLProtocol.handler = { req in
                if req.url == plan.checksums.downloadURL {
                    return .streamed(status: 200, headers: [:], chunks: [oversizedSums])
                }
                return .data(status: 200, body: Data("should-not-run".utf8))
            }
            let (sumsLargeResult, _) = syncDownload(plan, into: dir)
            Assert.eq(sumsLargeResult, .failure(.tooLarge), "超过 64 KB 的 SHA256SUMS.txt 应返回 tooLarge")
            Assert.eq(UpdateStubURLProtocol.recordedRequests.count, 1, "校验清单超限不应发起安装包下载")

            // 2. 安装包 Content-Length 超过 100 MB
            UpdateStubURLProtocol.handler = { req in
                if req.url == plan.checksums.downloadURL {
                    return .data(status: 200, body: Data(checksumsText.utf8))
                }
                return .streamed(
                    status: 200,
                    headers: ["Content-Length": "\(UpdateCheck.maxPackageBytes + 1)"],
                    chunks: [Data(repeating: 0x01, count: 64)]
                )
            }
            let (knownLargeResult, _) = syncDownload(plan, into: dir)
            Assert.eq(knownLargeResult, .failure(.tooLarge), "已知长度超 100 MB 应返回 tooLarge")
            Assert.isFalse(
                FileManager.default.fileExists(atPath: dir.appendingPathComponent(plan.asset.name + ".part").path),
                "超限失败不应残留 .part"
            )

            // 3. chunked 未知总长度（无 Content-Length），实际接收字节超限
            let chunkedParts = [
                Data(repeating: 0x02, count: 400),
                Data(repeating: 0x03, count: 400),
                Data(repeating: 0x04, count: 400),
            ]
            UpdateStubURLProtocol.handler = { req in
                if req.url == plan.checksums.downloadURL {
                    return .data(status: 200, body: Data(checksumsText.utf8))
                }
                return .streamed(status: 200, headers: [:], chunks: chunkedParts)
            }
            let (chunkedLargeResult, _) = syncDownload(plan, into: dir, maxPackageBytes: 1024)
            Assert.eq(chunkedLargeResult, .failure(.tooLarge), "chunked 未知长度实际超限应返回 tooLarge")
            Assert.isFalse(
                FileManager.default.fileExists(atPath: dir.appendingPathComponent(plan.asset.name + ".part").path),
                "chunked 超限失败不应残留 .part"
            )
            Assert.isFalse(
                FileManager.default.fileExists(atPath: dir.appendingPathComponent(plan.asset.name).path),
                "chunked 超限失败不应生成最终文件"
            )
        }
    }

    private static func testDownloadRejectsNon200StatusAndRedirects() {
        withStubProtocol {
            let dir = FileManager.default.temporaryDirectory
                .appendingPathComponent("goforbuddy-dl-err-\(UUID().uuidString)")
            try! FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            defer { try? FileManager.default.removeItem(at: dir) }

            let plan = makeTestPlan()
            let validHash = String(repeating: "c", count: 64)
            let checksumsText = "\(validHash)  \(plan.asset.name)\n"

            // 1. 安装包 HTTP 404 / 500 / 429
            for (status, expected): (Int, UpdateError) in [
                (404, .noRelease),
                (500, .http(500)),
                (429, .rateLimited),
            ] {
                UpdateStubURLProtocol.handler = { req in
                    if req.url == plan.checksums.downloadURL {
                        return .data(status: 200, body: Data(checksumsText.utf8))
                    }
                    return .data(status: status, body: Data("error".utf8))
                }
                let (res, _) = syncDownload(plan, into: dir)
                Assert.eq(res, .failure(expected), "安装包 HTTP \(status) 应返回 \(expected)")
                Assert.isFalse(
                    FileManager.default.fileExists(atPath: dir.appendingPathComponent(plan.asset.name + ".part").path),
                    "HTTP \(status) 不应残留 .part"
                )
            }

            // 2. 安装包 HTTPS -> HTTP 重定向降级必须被拒绝（即使在覆盖模式）
            UpdateStubURLProtocol.recordedRequests = []
            let downgradeTarget = URL(string: "http://127.0.0.1:9000/pkg.dmg")!
            UpdateStubURLProtocol.handler = { req in
                if req.url == plan.checksums.downloadURL {
                    return .data(status: 200, body: Data(checksumsText.utf8))
                }
                if req.url == plan.asset.downloadURL {
                    return .redirect(status: 302, location: downgradeTarget)
                }
                return .data(status: 200, body: Data("should-not-follow".utf8))
            }
            let (downgraded, _) = syncDownload(plan, into: dir, allowLoopbackHTTP: true)
            Assert.eq(
                downgraded,
                .failure(.insecureURL(downgradeTarget.absoluteString)),
                "安装包 HTTPS -> HTTP 重定向降级应返回 insecureURL"
            )
            Assert.eq(UpdateStubURLProtocol.recordedRequests.count, 2, "降级重定向不应发出第三跳请求")

            // 3. 初始 URL 不合法时不发起任何请求
            UpdateStubURLProtocol.recordedRequests = []
            let insecurePlan = makeTestPlan(assetURL: URL(string: "http://evil.example.com/pkg.dmg")!)
            let (insecureRes, _) = syncDownload(insecurePlan, into: dir, allowLoopbackHTTP: true)
            Assert.eq(
                insecureRes,
                .failure(.insecureURL("http://evil.example.com/pkg.dmg")),
                "非法初始安装包 URL 应直接拒绝"
            )
            Assert.eq(UpdateStubURLProtocol.recordedRequests.count, 0, "非法初始 URL 不应发起任何请求")
        }
    }

    private static func testWebFallbackParsing() {
        let jsonTag = UpdateCheck.parseWebTag(
            data: Data(#"{"id":1,"tag_name":"v0.5.0"}"#.utf8),
            finalURL: URL(string: "https://github.com/westzhao13/go-for-buddy/releases/latest")
        )
        Assert.eq(jsonTag?.tag, "v0.5.0", "优先从 Web JSON 解析 tag_name")
        Assert.eq(jsonTag?.version, AppVersion("0.5.0"), "Web JSON 版本解析")

        let urlTag = UpdateCheck.parseWebTag(
            data: Data("<html><body>Release page</body></html>".utf8),
            finalURL: URL(string: "https://github.com/westzhao13/go-for-buddy/releases/tag/v0.6.1")
        )
        Assert.eq(urlTag?.tag, "v0.6.1", "JSON 缺失时从重定向 URL 解析 tag")
        Assert.eq(urlTag?.version, AppVersion("0.6.1"), "重定向 URL 版本解析")

        let html = """
        <div class="Box">
          <ul>
            <li><a href="/westzhao13/go-for-buddy/archive/refs/tags/v0.5.0.zip">Source</a></li>
            <li><a href="/westzhao13/go-for-buddy/releases/download/v0.5.0/GoForBuddy-0.5.0-arm64.dmg" rel="nofollow">dmg</a></li>
            <li><a href="/westzhao13/go-for-buddy/releases/download/v0.5.0/GoForBuddy-0.5.0-arm64.dmg">dup</a></li>
            <li><a href="/westzhao13/go-for-buddy/releases/download/v0.5.0/SHA256SUMS.txt?foo=1">sums</a></li>
            <li><a href="/westzhao13/go-for-buddy/releases/download/v0.4.0/old.dmg">other tag</a></li>
          </ul>
        </div>
        """
        let baseURL = URL(string: "https://github.com/westzhao13/go-for-buddy/releases/expanded_assets/v0.5.0")!
        let assets = UpdateCheck.parseExpandedAssets(html: html, tag: "v0.5.0", baseURL: baseURL)
        Assert.eq(assets.map(\.name), ["GoForBuddy-0.5.0-arm64.dmg", "SHA256SUMS.txt"], "仅提取目标 tag 的附件并去重")
        Assert.eq(
            assets.first?.downloadURL.absoluteString,
            "https://github.com/westzhao13/go-for-buddy/releases/download/v0.5.0/GoForBuddy-0.5.0-arm64.dmg",
            "解析绝对下载 URL"
        )
        Assert.eq(
            assets.last?.downloadURL.absoluteString,
            "https://github.com/westzhao13/go-for-buddy/releases/download/v0.5.0/SHA256SUMS.txt?foo=1",
            "保留有效下载参数"
        )
    }

    private static func testFetchLatestFallsBackToWebOnRateLimit(_ fixtures: [String: Any]) {
        withStubProtocol {
            let primary = UpdateCheck.defaultEndpoint
            let webLatest = URL(string: "https://github.com/westzhao13/go-for-buddy/releases/latest")!
            let webTagPage = URL(string: "https://github.com/westzhao13/go-for-buddy/releases/tag/v0.5.0")!
            let expanded = URL(string: "https://github.com/westzhao13/go-for-buddy/releases/expanded_assets/v0.5.0")!
            let expandedHTML = """
            <a href="/westzhao13/go-for-buddy/releases/download/v0.5.0/GoForBuddy-0.5.0-arm64.dmg">dmg</a>
            <a href="/westzhao13/go-for-buddy/releases/download/v0.5.0/SHA256SUMS.txt">sums</a>
            """

            // 1. 默认端点 403 限流 -> 自动回退 Web Releases 并返回完整 ReleaseInfo
            UpdateStubURLProtocol.recordedRequests = []
            UpdateStubURLProtocol.handler = { req in
                switch req.url {
                case primary:
                    return .data(status: 403, body: Data(#"{"message":"API rate limit exceeded"}"#.utf8))
                case webLatest:
                    return .redirect(status: 302, location: webTagPage)
                case webTagPage:
                    return .data(status: 200, body: Data(#"{"id":1,"tag_name":"v0.5.0"}"#.utf8))
                case expanded:
                    return .data(status: 200, body: Data(expandedHTML.utf8))
                default:
                    return .data(status: 404, body: Data())
                }
            }
            let sem = DispatchSemaphore(value: 0)
            var fallbackResult: Result<ReleaseInfo, UpdateError>!
            UpdateCheck.fetchLatest(
                from: primary,
                allowLoopbackHTTP: false,
                webFallbackLatestURL: webLatest
            ) {
                fallbackResult = $0
                sem.signal()
            }
            sem.wait()

            switch fallbackResult! {
            case .success(let info):
                Assert.eq(info.tag, "v0.5.0", "限流回退应获取最新 tag")
                Assert.eq(info.assets.count, 2, "限流回退应获取全部附件")
                let eval = UpdateCheck.evaluate(
                    current: AppVersion("0.4.2")!,
                    release: info,
                    arch: "arm64"
                )
                Assert.isTrue({
                    if case .success(.available) = eval { return true }
                    return false
                }(), "回退结果应能正常匹配升级计划")
            case .failure(let error):
                Assert.isTrue(false, "主 API 限流应自动回退 Web，实际失败：\(error)")
            }

            // 2. 显式非默认端点 403 不应回退，直接返回 rateLimited
            let customURL = URL(string: "http://127.0.0.1:9911/releases/latest")!
            UpdateStubURLProtocol.recordedRequests = []
            UpdateStubURLProtocol.handler = { _ in
                .data(status: 403, body: Data("rate limited".utf8))
            }
            let sem2 = DispatchSemaphore(value: 0)
            var customResult: Result<ReleaseInfo, UpdateError>!
            UpdateCheck.fetchLatest(from: customURL, allowLoopbackHTTP: true) {
                customResult = $0
                sem2.signal()
            }
            sem2.wait()
            Assert.eq(customResult, .failure(.rateLimited), "显式覆盖端点限流不应静默回退")
            Assert.eq(UpdateStubURLProtocol.recordedRequests.count, 1, "显式覆盖端点只请求一次")
        }
    }
}

private final class UpdateStubURLProtocol: URLProtocol {
    enum StubResponse {
        case data(status: Int, body: Data)
        case streamed(status: Int, headers: [String: String], chunks: [Data])
        case redirect(status: Int, location: URL)
        case error(Error)
    }

    static let lock = NSLock()
    static var handler: ((URLRequest) -> StubResponse)?
    static var recordedRequests: [URLRequest] = []
    private let stopLock = NSLock()
    private var isStopped = false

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
        case .streamed(let status, let headers, let chunks):
            let response = HTTPURLResponse(
                url: url,
                statusCode: status,
                httpVersion: "HTTP/1.1",
                headerFields: headers
            )!
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            for chunk in chunks {
                stopLock.lock()
                let stopped = isStopped
                stopLock.unlock()
                if stopped { return }
                client?.urlProtocol(self, didLoad: chunk)
            }
            stopLock.lock()
            let stopped = isStopped
            stopLock.unlock()
            if !stopped {
                client?.urlProtocolDidFinishLoading(self)
            }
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

    override func stopLoading() {
        stopLock.lock()
        isStopped = true
        stopLock.unlock()
    }
}
