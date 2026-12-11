import Darwin
import Foundation

enum SensitiveDataTests {
    static func run() {
        testProbeReasonDoesNotPersistWorkspaceIDs()
        testProviderConfigIsOwnerReadableOnly()
        testConfigDirectoryIsOwnerAccessibleOnly()
        testProbeCacheIsOwnerReadableOnly()
        testLogFileIsOwnerReadableOnly()
        testCachedProbeDetailsAreRedactedOnLoad()
        testKnownCredentialIsRedactedWithoutPrefix()
        testGenericProbeReasonIsRedacted()
        testCommonCredentialFieldsAreRedacted()
        testBenignTokenCountIsPreserved()
        testChildEnvironmentDropsAPIKey()
        testLegacyBridgeGetsOnlyItsRequiredOptions()
        testWorkBuddyConfigIsOwnerReadableOnly()
        testForeignDirectoryPermissionsArePreserved()
        testLogScrubRedactsInPlace()
        testCleanProbeCacheIsNotRewritten()
    }

    private static func testProbeReasonDoesNotPersistWorkspaceIDs() {
        let model = ModelInfo(spec: CustomModelSpec(
            id: "test-model",
            name: nil,
            context: nil,
            vision: nil,
            tools: nil,
            recommendedAPI: nil
        ))
        let message = """
        Turn on training at https://opencode.ai/console/wrk_TESTWORKSPACE123456/settings/privacy#training
        """
        guard let reason = ProbeReason.explain(status: 400, message: message, model: model) else {
            Assert.failures.append("训练数据提示应生成处理建议")
            return
        }
        Assert.isFalse(reason.contains("wrk_"), "探活原因不得保留工作区 ID")
        Assert.isFalse(reason.contains("/console/"), "探活原因不得保留账号控制台链接")
    }

    private static func testProviderConfigIsOwnerReadableOnly() {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-sensitive-\(UUID().uuidString)").path
        try! FileManager.default.createDirectory(atPath: directory, withIntermediateDirectories: true)
        ConfigStore.directoryOverride = directory
        defer {
            ConfigStore.directoryOverride = nil
            try? FileManager.default.removeItem(atPath: directory)
        }

        try! ConfigStore.save([.opencodeGo])
        let attributes = try! FileManager.default.attributesOfItem(atPath: ConfigStore.providersPath)
        let permissions = (attributes[.posixPermissions] as? NSNumber)?.intValue ?? 0
        Assert.eq(permissions & 0o777, 0o600, "providers.json 仅允许当前用户读写")
    }

    private static func testConfigDirectoryIsOwnerAccessibleOnly() {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-sensitive-\(UUID().uuidString)").path
        ConfigStore.directoryOverride = directory
        defer {
            ConfigStore.directoryOverride = nil
            try? FileManager.default.removeItem(atPath: directory)
        }

        try! ConfigStore.save([.opencodeGo])
        let attributes = try! FileManager.default.attributesOfItem(atPath: directory)
        let permissions = (attributes[.posixPermissions] as? NSNumber)?.intValue ?? 0
        Assert.eq(permissions & 0o777, 0o700, "配置目录仅允许当前用户访问")
    }

    private static func testProbeCacheIsOwnerReadableOnly() {
        let path = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-cache-\(UUID().uuidString).json").path
        ProbeCache.pathOverride = path
        defer {
            ProbeCache.pathOverride = nil
            try? FileManager.default.removeItem(atPath: path)
        }

        let cache = ProbeCache(entries: [:])
        cache.save()
        let attributes = try! FileManager.default.attributesOfItem(atPath: path)
        let permissions = (attributes[.posixPermissions] as? NSNumber)?.intValue ?? 0
        Assert.eq(permissions & 0o777, 0o600, "probe-cache.json 仅允许当前用户读写")
    }

    private static func testLogFileIsOwnerReadableOnly() {
        let path = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-log-\(UUID().uuidString).log").path
        defer { try? FileManager.default.removeItem(atPath: path) }

        try? Log.open(path)?.close()
        let attributes = try! FileManager.default.attributesOfItem(atPath: path)
        let permissions = (attributes[.posixPermissions] as? NSNumber)?.intValue ?? 0
        Assert.eq(permissions & 0o777, 0o600, "日志文件仅允许当前用户读写")
    }

    private static func testCachedProbeDetailsAreRedactedOnLoad() {
        let path = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-cache-\(UUID().uuidString).json").path
        ProbeCache.pathOverride = path
        defer {
            ProbeCache.pathOverride = nil
            try? FileManager.default.removeItem(atPath: path)
        }

        let raw = """
        https://opencode.ai/console/wrk_TESTWORKSPACE123456/settings
        \(NSHomeDirectory())/Library/Application Support/secret.json
        """
        let result = ProbeResult(status: 400, available: false, toolCalls: nil, latency: 1,
                                 error: raw, ts: Int(Date().timeIntervalSince1970), reason: raw)
        let data = try! JSONEncoder().encode(["cached": result])
        try! data.write(to: URL(fileURLWithPath: path))

        let cache = ProbeCache.load()
        let loaded = cache.entries["cached"]
        Assert.isFalse(loaded?.error?.contains("wrk_") == true, "缓存错误不得保留工作区 ID")
        Assert.isFalse(loaded?.reason?.contains(NSHomeDirectory()) == true, "缓存原因不得保留用户主目录")
        let persisted = try! String(contentsOfFile: path, encoding: .utf8)
        Assert.isFalse(persisted.contains("wrk_"), "加载后磁盘缓存不得保留工作区 ID")
        Assert.isFalse(persisted.contains(NSHomeDirectory()), "加载后磁盘缓存不得保留用户主目录")
        let attributes = try! FileManager.default.attributesOfItem(atPath: path)
        let permissions = (attributes[.posixPermissions] as? NSNumber)?.intValue ?? 0
        Assert.eq(permissions & 0o777, 0o600, "加载后磁盘缓存应收紧权限")
    }

    private static func testChildEnvironmentDropsAPIKey() {
        let environment = ProxyManager.sanitizedEnvironment([
            "OPENCODE_GO_API_KEY": "sk-test-secret",
            "GITHUB_TOKEN": "ghp-test-secret",
            "GOFORBUDDY_API_KEY": "unexpected-secret",
            "PATH": "/usr/bin:/bin",
        ])
        Assert.isTrue(environment["OPENCODE_GO_API_KEY"] == nil, "子进程环境不得继承 API Key")
        Assert.isTrue(environment["GITHUB_TOKEN"] == nil, "子进程环境不得继承其他令牌")
        Assert.isTrue(environment["GOFORBUDDY_API_KEY"] == nil, "子进程环境不得继承未列入白名单的变量")
        Assert.eq(environment["PATH"], "/usr/bin:/bin", "子进程保留必要环境")
    }

    private static func testLegacyBridgeGetsOnlyItsRequiredOptions() {
        let environment = ProxyManager.sanitizedEnvironment(
            [
                "OPENCODE_GO_API_KEY": "opaque-legacy-key",
                "GITHUB_TOKEN": "ghp-test-secret",
                "PORT": "8799",
                "BIND": "127.0.0.1",
                "BRIDGE_UA": "legacy-bridge/1.0",
                "PATH": "/usr/bin:/bin",
            ],
            legacyBridge: true
        )
        Assert.eq(environment["OPENCODE_GO_API_KEY"], "opaque-legacy-key", "旧桥保留显式密钥")
        Assert.eq(environment["PORT"], "8799", "旧桥保留端口")
        Assert.eq(environment["BIND"], "127.0.0.1", "旧桥保留监听地址")
        Assert.eq(environment["BRIDGE_UA"], "legacy-bridge/1.0", "旧桥保留 User-Agent")
        Assert.isTrue(environment["GITHUB_TOKEN"] == nil, "旧桥不得继承其他令牌")
    }

    private static func testKnownCredentialIsRedactedWithoutPrefix() {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-credential-\(UUID().uuidString)").path
        CredentialStore.directoryOverride = directory
        defer {
            CredentialStore.directoryOverride = nil
            try? FileManager.default.removeItem(atPath: directory)
        }

        let secret = "opaque-live-key-1234567890"
        try! CredentialStore.setKey(secret, for: "custom-provider")
        let redacted = SensitiveData.redact("upstream rejected \(secret)")
        Assert.isFalse(redacted.contains(secret), "无固定前缀的已存凭据也必须被擦除")
    }

    private static func testGenericProbeReasonIsRedacted() {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-credential-\(UUID().uuidString)").path
        CredentialStore.directoryOverride = directory
        defer {
            CredentialStore.directoryOverride = nil
            try? FileManager.default.removeItem(atPath: directory)
        }

        let secret = "opaque-live-key-1234567890"
        try! CredentialStore.setKey(secret, for: "custom-provider")
        let model = ModelInfo(spec: CustomModelSpec(
            id: "test-model",
            name: nil,
            context: nil,
            vision: nil,
            tools: nil,
            recommendedAPI: nil
        ))
        let message = "failed with \(secret) for wrk_TESTWORKSPACE123456"
        let reason = ProbeReason.explain(status: 500, message: message, model: model)
        Assert.isFalse(reason?.contains(secret) == true, "通用探活原因不得回显已存凭据")
        Assert.isFalse(reason?.contains("wrk_") == true, "通用探活原因不得回显工作区 ID")
    }

    private static func testCommonCredentialFieldsAreRedacted() {
        let raw = """
        apiKey=abcdefghijklmnop clientAPIKey: qrstuvwxyz123456
        x-api-key: zyxwvutsrqponml Authorization: Basic YWJjOmRlZg==
        Cookie: session=abcdefghijklmnop
        """
        let redacted = SensitiveData.redact(raw)
        for value in [
            "abcdefghijklmnop",
            "qrstuvwxyz123456",
            "zyxwvutsrqponml",
            "YWJjOmRlZg==",
        ] {
            Assert.isFalse(redacted.contains(value), "常见凭据字段值必须被擦除")
        }
        Assert.isFalse(redacted.contains("session=abcdefghijklmnop"), "Cookie 值必须被擦除")
    }

    private static func testBenignTokenCountIsPreserved() {
        Assert.eq(SensitiveData.redact("token: 16"), "token: 16", "普通数值不得被误判为令牌")
    }

    private static func testWorkBuddyConfigIsOwnerReadableOnly() {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-workbuddy-\(UUID().uuidString)").path
        let path = directory + "/models.json"
        try! FileManager.default.createDirectory(atPath: directory, withIntermediateDirectories: true)
        WorkBuddyAdapter.configPathOverride = path
        defer {
            WorkBuddyAdapter.configPathOverride = nil
            try? FileManager.default.removeItem(atPath: directory)
        }

        let model = ModelInfo(spec: CustomModelSpec(
            id: "model-a",
            name: "Model A",
            context: nil,
            vision: nil,
            tools: true,
            recommendedAPI: nil
        ))
        _ = try! WorkBuddyAdapter.write(models: [model], profile: .opencodeGo)
        let attributes = try! FileManager.default.attributesOfItem(atPath: path)
        let permissions = (attributes[.posixPermissions] as? NSNumber)?.intValue ?? 0
        Assert.eq(permissions & 0o777, 0o600, "WorkBuddy 配置仅允许当前用户读写")
    }

    private static func testForeignDirectoryPermissionsArePreserved() {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-foreign-\(UUID().uuidString)").path
        let directory = root + "/foreign"
        let path = directory + "/models.json"
        let fileManager = FileManager.default
        try! fileManager.createDirectory(atPath: directory, withIntermediateDirectories: true)
        try! fileManager.setAttributes([.posixPermissions: 0o755], ofItemAtPath: directory)
        defer { try? fileManager.removeItem(atPath: root) }

        try! PrivateFile.write(Data("{}".utf8), to: path, hardenDirectory: false)

        let directoryPermissions = (try! fileManager.attributesOfItem(atPath: directory)[.posixPermissions]
            as? NSNumber)?.intValue ?? 0
        Assert.eq(directoryPermissions & 0o777, 0o755, "第三方目录权限不得被改写")
        let filePermissions = (try! fileManager.attributesOfItem(atPath: path)[.posixPermissions]
            as? NSNumber)?.intValue ?? 0
        Assert.eq(filePermissions & 0o777, 0o600, "写入的文件仍仅属主可读写")
    }

    private static func testLogScrubRedactsInPlace() {
        let path = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-scrub-\(UUID().uuidString).log").path
        let credentialDirectory = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-scrub-credential-\(UUID().uuidString)").path
        CredentialStore.directoryOverride = credentialDirectory
        defer {
            CredentialStore.directoryOverride = nil
            try? FileManager.default.removeItem(atPath: path)
            try? FileManager.default.removeItem(atPath: credentialDirectory)
        }

        let secret = "opaque-log-key-1234567890"
        try! CredentialStore.setKey(secret, for: "custom-provider")
        try! "line with \(secret) and wrk_TESTWORKSPACE123456\n"
            .write(toFile: path, atomically: true, encoding: .utf8)
        let before = inode(path)

        Log.scrub(path)

        let contents = try! String(contentsOfFile: path, encoding: .utf8)
        Assert.isFalse(contents.contains(secret), "历史日志中的已知凭据应被擦除")
        Assert.isFalse(contents.contains("wrk_"), "历史日志中的工作区 ID 应被擦除")
        let after = inode(path)
        Assert.eq(after, before, "清洗应原地覆盖以保持 inode")
        let permissions = (try! FileManager.default.attributesOfItem(atPath: path)[.posixPermissions]
            as? NSNumber)?.intValue ?? 0
        Assert.eq(permissions & 0o777, 0o600, "清洗后日志仅属主可读写")
    }

    private static func testCleanProbeCacheIsNotRewritten() {
        let path = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-cache-\(UUID().uuidString).json").path
        ProbeCache.pathOverride = path
        defer {
            ProbeCache.pathOverride = nil
            try? FileManager.default.removeItem(atPath: path)
        }

        let result = ProbeResult(status: 200, available: true, toolCalls: 1, latency: 1,
                                 error: nil, ts: Int(Date().timeIntervalSince1970), reason: nil)
        ProbeCache(entries: ["clean": result]).save()
        try! FileManager.default.setAttributes([.posixPermissions: 0o644], ofItemAtPath: path)
        let before = inode(path)

        let loaded = ProbeCache.load()

        Assert.notNil(loaded.entries["clean"], "干净缓存应原样读回")
        let after = inode(path)
        Assert.eq(after, before, "内容未变的缓存不应被重写")
        let permissions = (try! FileManager.default.attributesOfItem(atPath: path)[.posixPermissions]
            as? NSNumber)?.intValue ?? 0
        Assert.eq(permissions & 0o777, 0o600, "读取后缓存权限仍应收紧")
    }

    private static func inode(_ path: String) -> Int {
        var info = Darwin.stat()
        guard lstat(path, &info) == 0 else { return 0 }
        return Int(info.st_ino)
    }
}
