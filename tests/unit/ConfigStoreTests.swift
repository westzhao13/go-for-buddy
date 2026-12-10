import Foundation

enum ConfigStoreTests {
    static func run() {
        testLegacyMigration()
        testBrokenJSONIsVisible()
        testEmptyProvidersAreRepresentable()
        testMissingActiveProviderIsVisible()
        testValidationRejectsDuplicateAndSelfLoop()
    }

    private static func withTempDirectory(_ body: (String) throws -> Void) {
        let path = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-tests-\(UUID().uuidString)").path
        try! FileManager.default.createDirectory(atPath: path, withIntermediateDirectories: true)
        ConfigStore.directoryOverride = path
        CredentialStore.directoryOverride = path
        defer {
            ConfigStore.directoryOverride = nil
            CredentialStore.directoryOverride = nil
            try? FileManager.default.removeItem(atPath: path)
        }
        try! body(path)
    }

    private static func testLegacyMigration() {
        withTempDirectory { directory in
            let legacy = """
            [
              {
                "id": "opencode-go",
                "name": "OpenCode Go",
                "baseURL": "http://127.0.0.1:8787/v1",
                "vendor": "OpenCode Go",
                "apiKeyPlaceholder": "bridge"
              }
            ]
            """
            try legacy.write(toFile: directory + "/providers.json", atomically: true, encoding: .utf8)
            let result = ConfigStore.load()
            switch result {
            case .success(let providers):
                Assert.eq(providers.count, 1, "v1 迁移条目数")
                Assert.eq(providers[0].kind, .preset, "v1 迁移 kind")
                Assert.eq(providers[0].upstreamBaseURL, ProviderProfile.opencodeGo.upstreamBaseURL, "v1 迁移上游")
                let backups = try! FileManager.default.contentsOfDirectory(atPath: directory)
                    .filter { $0.hasPrefix("providers.json.bak-") }
                Assert.eq(backups.count, 1, "v1 迁移备份")
            case .failure(let error):
                Assert.failures.append("v1 迁移失败：\(error)")
            }
        }
    }

    private static func testBrokenJSONIsVisible() {
        withTempDirectory { directory in
            try "{ broken".write(toFile: directory + "/providers.json", atomically: true, encoding: .utf8)
            switch ConfigStore.load() {
            case .success:
                Assert.failures.append("坏 JSON 不应静默回退")
            case .failure:
                break
            }
        }
    }

    private static func testEmptyProvidersAreRepresentable() {
        withTempDirectory { directory in
            let payload = #"{"version":2,"providers":[]}"#
            try payload.write(toFile: directory + "/providers.json", atomically: true, encoding: .utf8)
            switch ConfigStore.load() {
            case .success(let providers):
                Assert.eq(providers.count, 0, "空 providers 数组")
            case .failure(let error):
                Assert.failures.append("空 providers 解析失败：\(error)")
            }
        }
    }

    private static func testValidationRejectsDuplicateAndSelfLoop() {
        var first = ProviderProfile.opencodeGo
        first.upstreamBaseURL = "http://127.0.0.1:8787/v1"
        let duplicate = first
        let errors = ProviderValidation.validate([first, duplicate], port: 8787)
        Assert.isTrue(errors.contains { $0.contains("重复") }, "重复 id 校验")
        Assert.isTrue(errors.contains { $0.contains("代理自身") }, "自环上游校验")
    }

    private static func testMissingActiveProviderIsVisible() {
        withTempDirectory { directory in
            let payload = #"{"version":2,"providers":[]}"#
            try! payload.write(toFile: directory + "/providers.json", atomically: true, encoding: .utf8)
            try! #"{"id":"missing"}"#.write(
                toFile: directory + "/active-provider.json",
                atomically: true,
                encoding: .utf8
            )
            switch ConfigStore.active() {
            case .success:
                Assert.failures.append("不存在的激活项不应静默成功")
            case .failure:
                break
            }
        }
    }
}
