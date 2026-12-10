import Foundation

enum ProxyRoutingTests {
    static func run() {
        testExactPathAllowlist()
        testUnsafePathRejection()
        testUpstreamURLUsesBaseAndQuery()
        testHeaderInjectionIsProfileDriven()
    }

    private static func testExactPathAllowlist() {
        Assert.isTrue(ProxyServer.isAllowed(method: "GET", path: "/v1/models"), "GET models 允许")
        Assert.isTrue(ProxyServer.isAllowed(method: "POST", path: "/v1/chat/completions"), "POST chat 允许")
        Assert.isFalse(ProxyServer.isAllowed(method: "GET", path: "/v1/models/extra"), "models 子路径拒绝")
        Assert.isFalse(ProxyServer.isAllowed(method: "GET", path: "/v1/chat/completions"), "GET chat 拒绝")
    }

    private static func testUnsafePathRejection() {
        Assert.isFalse(ProxyServer.isAllowed(method: "GET", path: "/v1/models/../x"), ".. 路径拒绝")
        Assert.isFalse(ProxyServer.isAllowed(method: "GET", path: "//v1/models"), "双斜杠路径拒绝")
        Assert.isFalse(ProxyServer.isAllowed(method: "GET", path: "/v1/%2e%2e/models"), "encoded .. 路径拒绝")
    }

    private static func testUpstreamURLUsesBaseAndQuery() {
        var profile = ProviderProfile.opencodeGo
        profile.upstreamBaseURL = "https://api.example.com/custom/v1"
        let config = try! ProxyServer.Config(profile: profile, credential: "sk-test", port: 8787)
        let url = ProxyServer.upstreamURL(
            forPath: "/v1/models",
            query: "limit=10",
            config: config
        )
        Assert.eq(url?.absoluteString, "https://api.example.com/custom/v1/models?limit=10", "上游 URL")
    }

    private static func testHeaderInjectionIsProfileDriven() {
        var profile = ProviderProfile.opencodeGo
        profile.kind = .custom
        profile.id = "custom"
        profile.name = "Custom"
        profile.vendor = "Custom"
        profile.upstreamBaseURL = "https://api.example.com/v1"
        profile.injectSessionHeader = true
        profile.userAgent = "GoForBuddy/0.3.0"
        let config = try! ProxyServer.Config(profile: profile, credential: "", port: 8787)
        let request = ProxyServer.makeUpstreamRequest(
            method: "POST",
            path: "/v1/chat/completions",
            headers: ["accept": "application/json"],
            body: Data(#"{"model":"m","stream":false}"#.utf8),
            config: config
        )
        Assert.isTrue(request?.value(forHTTPHeaderField: "Authorization") == nil, "空 key 不发 Authorization")
        Assert.isTrue(
            request?.value(forHTTPHeaderField: "x-opencode-session") == nil,
            "自定义 API 即使旧配置开启也不发 session"
        )

        let presetConfig = try! ProxyServer.Config(
            profile: .opencodeGo,
            credential: "sk-test",
            port: 8787
        )
        let presetRequest = ProxyServer.makeUpstreamRequest(
            method: "POST",
            path: "/v1/chat/completions",
            headers: ["accept": "application/json"],
            body: Data(#"{"model":"m","stream":false}"#.utf8),
            config: presetConfig
        )
        Assert.isTrue(
            presetRequest?.value(forHTTPHeaderField: "x-opencode-session") != nil,
            "OpenCode Go 预置仍注入 session"
        )
    }
}
