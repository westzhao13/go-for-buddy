import Foundation

enum ConfigStoreTests {
    static func run() {
        testLegacyMigration()
        testBrokenJSONIsVisible()
        testEmptyProvidersAreRepresentable()
        testMissingActiveProviderIsVisible()
        testValidationRejectsDuplicateAndSelfLoop()
        testLegacyMigrationDoesNotBackUpSecret()
        testLoadHardensExistingFilesAndBackups()
        testActiveProviderWriteIsOwnerReadableOnly()
        testSaveBackupIsRedacted()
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

    private static func testLegacyMigrationDoesNotBackUpSecret() {
        withTempDirectory { directory in
            let secret = "opaque-legacy-key-1234567890"
            let legacy = """
            [
              {
                "id": "custom-1",
                "name": "Custom",
                "baseURL": "https://api.example.com/v1",
                "vendor": "Custom",
                "apiKeyPlaceholder": "\(secret)"
              }
            ]
            """
            try legacy.write(toFile: directory + "/providers.json", atomically: true, encoding: .utf8)
            _ = ConfigStore.load()

            Assert.eq(CredentialStore.key(for: "custom-1"), secret, "v1 真实密钥迁入凭据存储")
            let providers = try! String(contentsOfFile: directory + "/providers.json", encoding: .utf8)
            Assert.isFalse(providers.contains(secret), "v2 配置不得保留真实密钥")
            let backups = try! FileManager.default.contentsOfDirectory(atPath: directory)
                .filter { $0.hasPrefix("providers.json.bak-") }
            Assert.eq(backups.count, 1, "v1 迁移保留一份脱敏备份")
            for backup in backups {
                let contents = try! String(
                    contentsOfFile: directory + "/" + backup,
                    encoding: .utf8
                )
                Assert.isFalse(contents.contains(secret), "v1 迁移备份不得保留真实密钥")
            }
        }
    }

    private static func testLoadHardensExistingFilesAndBackups() {
        withTempDirectory { directory in
            let secret = "opaque-existing-key-1234567890"
            try! ConfigStore.save([.opencodeGo])
            try! #"{"id":"opencode-go"}"#.write(
                toFile: directory + "/active-provider.json",
                atomically: true,
                encoding: .utf8
            )
            try! CredentialStore.setKey(secret, for: "custom-provider")
            let backup = directory + "/providers.json.bak-existing"
            try! "legacy \(secret)".write(toFile: backup, atomically: true, encoding: .utf8)
            try! FileManager.default.setAttributes(
                [.posixPermissions: 0o644],
                ofItemAtPath: ConfigStore.providersPath
            )
            try! FileManager.default.setAttributes(
                [.posixPermissions: 0o644],
                ofItemAtPath: ConfigStore.activePath
            )
            try! FileManager.default.setAttributes([.posixPermissions: 0o644], ofItemAtPath: backup)

            _ = ConfigStore.active()

            for path in [ConfigStore.providersPath, ConfigStore.activePath, backup] {
                let attributes = try! FileManager.default.attributesOfItem(atPath: path)
                let permissions = (attributes[.posixPermissions] as? NSNumber)?.intValue ?? 0
                Assert.eq(permissions & 0o777, 0o600, "已有配置文件应自动收紧权限：\(path)")
            }
            let contents = try! String(contentsOfFile: backup, encoding: .utf8)
            Assert.isFalse(contents.contains(secret), "已有配置备份中的已知凭据应被擦除")
        }
    }

    private static func testActiveProviderWriteIsOwnerReadableOnly() {
        withTempDirectory { _ in
            try! ConfigStore.save([.opencodeGo])
            try! ConfigStore.setActive(id: ProviderProfile.opencodeGo.id)
            let attributes = try! FileManager.default.attributesOfItem(atPath: ConfigStore.activePath)
            let permissions = (attributes[.posixPermissions] as? NSNumber)?.intValue ?? 0
            Assert.eq(permissions & 0o777, 0o600, "active-provider.json 仅允许当前用户读写")
        }
    }

    private static func testSaveBackupIsRedacted() {
        withTempDirectory { directory in
            let secret = "opaque-saved-key-1234567890"
            let document = """
            {
              "version": 2,
              "providers": [
                {
                  "id": "custom-1",
                  "kind": "custom",
                  "name": "Custom",
                  "vendor": "Custom",
                  "upstreamBaseURL": "https://api.example.com/v1",
                  "injectSessionHeader": false,
                  "userAgent": "GoForBuddy/0.3.1",
                  "clientAPIKey": "\(secret)"
                }
              ]
            }
            """
            try document.write(toFile: directory + "/providers.json", atomically: true, encoding: .utf8)
            try ConfigStore.save([.opencodeGo])

            let backups = try! FileManager.default.contentsOfDirectory(atPath: directory)
                .filter { $0.hasPrefix("providers.json.bak-") }
            Assert.eq(backups.count, 1, "保存时保留一份备份")
            for backup in backups {
                let contents = try! String(
                    contentsOfFile: directory + "/" + backup,
                    encoding: .utf8
                )
                Assert.isFalse(contents.contains(secret), "保存备份不得保留真实密钥")
            }
        }
    }
}
