import Foundation

enum UsageClientTests {
    static func run() {
        testParsesUsageWindows()
        testRejectsUnknownShape()
        testFiltersCustomProvidersWhileDisabled()
    }

    private static func testParsesUsageWindows() {
        let payload = """
        {
          "usage": {
            "rolling": {"status": "active", "percent": 62.4, "resetsAt": "2026-12-10T12:00:00Z"},
            "weekly": {"status": "active", "percent": 31, "resetsAt": 1796990400},
            "monthly": {"status": "active", "percent": 44.6, "resetsAt": "2026-12-22T00:00:00.000Z"}
          }
        }
        """
        let snapshot = GoUsageSnapshot.parse(Data(payload.utf8))
        Assert.isTrue(snapshot != nil, "解析 OpenCode Go 用量")
        Assert.eq(snapshot?.rolling.percentText, "62%", "5 小时用量百分比")
        Assert.eq(snapshot?.weekly.percentText, "31%", "每周用量百分比")
        Assert.eq(snapshot?.monthly.percentText, "45%", "每月用量百分比")
        Assert.isTrue(snapshot?.monthly.resetsAt != nil, "解析重置时间")
    }

    private static func testRejectsUnknownShape() {
        let payload = #"{"usage":{"rolling":{"percent":10}}}"#
        Assert.isTrue(
            GoUsageSnapshot.parse(Data(payload.utf8)) == nil,
            "缺少 weekly/monthly 时不应伪造用量"
        )
    }

    private static func testFiltersCustomProvidersWhileDisabled() {
        var custom = ProviderProfile.opencodeGo
        custom.id = "custom-1"
        custom.kind = .custom
        custom.name = "Custom"
        let visible = AppFeatures.visibleProviders(
            [.opencodeGo, custom],
            customEnabled: false
        )
        Assert.eq(visible.map(\.id), ["opencode-go"], "关闭自定义入口时仅显示预置供应商")
    }
}
