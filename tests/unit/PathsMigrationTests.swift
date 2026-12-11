import Foundation

enum PathsMigrationTests {
    static func run() {
        testMigrationCopiesPrivatelyAndRedactsText()
    }

    private static func testMigrationCopiesPrivatelyAndRedactsText() {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-migration-\(UUID().uuidString)").path
        let sourceApp = root + "/source-app"
        let sourceLogs = root + "/source-logs"
        let destinationApp = root + "/destination-app"
        let destinationLogs = root + "/destination-logs"
        defer { try? FileManager.default.removeItem(atPath: root) }

        let fileManager = FileManager.default
        try! fileManager.createDirectory(atPath: sourceApp, withIntermediateDirectories: true)
        try! fileManager.createDirectory(atPath: sourceLogs, withIntermediateDirectories: true)
        let secret = "opaque-legacy-key-1234567890"
        let providers = """
        [{"id":"custom-1","name":"Custom","baseURL":"https://api.example.com/v1",
          "vendor":"Custom","apiKeyPlaceholder":"\(secret)"}]
        """
        try! providers.write(toFile: sourceApp + "/providers.json", atomically: true, encoding: .utf8)
        try! #"{"id":"custom-1"}"#.write(
            toFile: sourceApp + "/active-provider.json",
            atomically: true,
            encoding: .utf8
        )
        let sensitiveText = "workspace wrk_TESTWORKSPACE123456 key \(secret)"
        try! sensitiveText.write(
            toFile: sourceApp + "/probe-cache.json",
            atomically: true,
            encoding: .utf8
        )
        try! sensitiveText.write(toFile: sourceLogs + "/modelbar.log", atomically: true, encoding: .utf8)
        try! sensitiveText.write(toFile: sourceLogs + "/bridge.log", atomically: true, encoding: .utf8)

        Paths.migrateIfNeeded(roots: Paths.MigrationRoots(
            sourceAppSupport: sourceApp,
            sourceLogs: sourceLogs,
            destinationAppSupport: destinationApp,
            destinationLogs: destinationLogs
        ))

        let copiedProviders = try! String(
            contentsOfFile: destinationApp + "/providers.json",
            encoding: .utf8
        )
        Assert.isTrue(copiedProviders.contains(secret), "迁移配置需保留密钥供后续迁入凭据存储")
        for path in [
            destinationApp + "/probe-cache.json",
            destinationLogs + "/goforbuddy.log",
            destinationLogs + "/bridge.log",
        ] {
            let contents = try! String(contentsOfFile: path, encoding: .utf8)
            Assert.isFalse(contents.contains(secret), "迁移文本不得保留旧配置密钥：\(path)")
            Assert.isFalse(contents.contains("wrk_"), "迁移文本不得保留工作区 ID：\(path)")
            let attributes = try! fileManager.attributesOfItem(atPath: path)
            let permissions = (attributes[.posixPermissions] as? NSNumber)?.intValue ?? 0
            Assert.eq(permissions & 0o777, 0o600, "迁移文件仅允许当前用户读写：\(path)")
        }
        for path in [destinationApp + "/providers.json", destinationApp + "/active-provider.json"] {
            let attributes = try! fileManager.attributesOfItem(atPath: path)
            let permissions = (attributes[.posixPermissions] as? NSNumber)?.intValue ?? 0
            Assert.eq(permissions & 0o777, 0o600, "迁移配置仅允许当前用户读写：\(path)")
        }
        let source = try! String(contentsOfFile: sourceApp + "/probe-cache.json", encoding: .utf8)
        Assert.eq(source, sensitiveText, "迁移不得修改旧目录")
    }
}
