import Foundation

enum CredentialStoreTests {
    static func run() {
        testRoundTripAndPermissions()
        testDotEnvParsing()
        testLegacyImport()
    }

    private static func withTempDirectory(_ body: (String) throws -> Void) {
        let path = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-credentials-\(UUID().uuidString)").path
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

    private static func testRoundTripAndPermissions() {
        withTempDirectory { directory in
            try! CredentialStore.setKey("  sk-secret\n", for: "opencode-go")
            Assert.eq(CredentialStore.key(for: "opencode-go"), "sk-secret", "凭据往返")
            let attributes = try! FileManager.default.attributesOfItem(
                atPath: directory + "/credentials.json"
            )
            let permissions = (attributes[.posixPermissions] as? NSNumber)?.intValue ?? 0
            Assert.eq(permissions & 0o777, 0o600, "credentials.json 权限")
        }
    }

    private static func testDotEnvParsing() {
        let path = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-env-\(UUID().uuidString)").path
        let text = """
        # comment
        export OPENCODE_GO_API_KEY="sk-quoted"
        OTHER=value # inline
        SINGLE='single'
        """
        try! text.write(toFile: path, atomically: true, encoding: .utf8)
        defer { try? FileManager.default.removeItem(atPath: path) }
        let values = CredentialStore.parseDotEnv(path: path)
        Assert.eq(values["OPENCODE_GO_API_KEY"], "sk-quoted", "dotenv export/quotes")
        Assert.eq(values["OTHER"], "value", "dotenv inline comment")
        Assert.eq(values["SINGLE"], "single", "dotenv single quotes")
    }

    private static func testLegacyImport() {
        withTempDirectory { _ in
            let imported = CredentialStore.importLegacyIfNeeded(
                environment: ["OPENCODE_GO_API_KEY": "sk-imported"],
                envFile: "/does/not/exist"
            )
            Assert.isTrue(imported, "legacy key 导入")
            Assert.eq(CredentialStore.key(for: "opencode-go"), "sk-imported", "legacy key 值")
            Assert.isFalse(
                CredentialStore.importLegacyIfNeeded(
                    environment: ["OPENCODE_GO_API_KEY": "sk-other"],
                    envFile: "/does/not/exist"
                ),
                "已有凭据不重复导入"
            )
        }
    }
}
