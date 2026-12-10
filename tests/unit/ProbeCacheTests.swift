import Foundation

enum ProbeCacheTests {
    static func run() {
        testProviderIsolation()
        testFailureShortTTL()
    }

    private static func withCache(_ body: (String) throws -> Void) {
        let path = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-cache-\(UUID().uuidString).json").path
        ProbeCache.pathOverride = path
        defer {
            ProbeCache.pathOverride = nil
            try? FileManager.default.removeItem(atPath: path)
        }
        try! body(path)
    }

    private static func testProviderIsolation() {
        withCache { _ in
            var cache = ProbeCache(entries: [:])
            let first = ProviderProfile.opencodeGo
            var second = ProviderProfile.opencodeGo
            second.id = "custom"
            second.kind = .custom
            second.upstreamBaseURL = "https://api.example.com/v1"
            let result = ProbeResult(status: 200, available: true, toolCalls: 0, latency: 1,
                                     error: nil, ts: Int(Date().timeIntervalSince1970), reason: nil)
            cache.store(result, profile: first, modelID: "same-model")
            Assert.notNil(cache.reusable(profile: first, modelID: "same-model"), "同供应商缓存命中")
            Assert.isTrue(cache.reusable(profile: second, modelID: "same-model") == nil, "跨供应商不命中")
        }
    }

    private static func testFailureShortTTL() {
        withCache { _ in
            var cache = ProbeCache(entries: [:])
            let profile = ProviderProfile.opencodeGo
            let now = Date()
            let failure = ProbeResult(status: 401, available: false, toolCalls: nil, latency: 1,
                                      error: "bad key", ts: Int(now.timeIntervalSince1970), reason: "鉴权失败")
            cache.store(failure, profile: profile, modelID: "m")
            Assert.notNil(cache.reusable(profile: profile, modelID: "m", now: now.addingTimeInterval(60)),
                          "失败短缓存")
            Assert.isTrue(cache.reusable(profile: profile, modelID: "m",
                                         now: now.addingTimeInterval(31 * 60)) == nil,
                          "失败缓存过期")
        }
    }
}
