import Foundation

enum WorkBuddyAdapterTests {
    static func run() {
        testEmptyResultDoesNotWrite()
        testInvalidExistingFileIsNotOverwritten()
        testProviderPartitionAndReport()
        testTopLevelArrayFormatIsPreserved()
        testBackupRetention()
        testPresetSuffixUsesKind()
        testInstallationDetection()
        testRestoreRemovesManagedEntriesAndKeepsForeign()
        testRestoreRemovesLegacyVendorRows()
        testRestorePreservesTopLevelArrayShape()
        testRestoreCreatesSafetyBackup()
        testRestoreWithoutManagedEntriesThrows()
        testRestoreWithMissingFileThrows()
        testHasManagedEntries()
    }

    private static func withConfig(_ body: (String) throws -> Void) {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-workbuddy-\(UUID().uuidString)").path
        try! FileManager.default.createDirectory(atPath: directory, withIntermediateDirectories: true)
        let path = directory + "/models.json"
        WorkBuddyAdapter.configPathOverride = path
        ConfigStore.directoryOverride = directory
        defer {
            WorkBuddyAdapter.configPathOverride = nil
            ConfigStore.directoryOverride = nil
            try? FileManager.default.removeItem(atPath: directory)
        }
        try! body(path)
    }

    private static func model() -> ModelInfo {
        ModelInfo(spec: CustomModelSpec(id: "model-a", name: "Model A", context: 1000,
                                        vision: false, tools: true, recommendedAPI: nil))
    }

    private static func profile() -> ProviderProfile {
        ProviderProfile(
            id: "custom-a",
            kind: .custom,
            name: "Custom A",
            vendor: "Custom A",
            upstreamBaseURL: "https://api.example.com/v1",
            injectSessionHeader: false,
            userAgent: "GoForBuddy/0.3.0",
            clientAPIKey: "bridge",
            customModels: nil
        )
    }

    private static func testEmptyResultDoesNotWrite() {
        withConfig { path in
            let original = #"{"models":[{"id":"keep","vendor":"Other"}]}"#
            try! original.write(toFile: path, atomically: true, encoding: .utf8)
            Assert.throwsError({
                try WorkBuddyAdapter.write(models: [], profile: profile())
            }, "空结果拒绝写入")
            Assert.eq(try! String(contentsOfFile: path, encoding: .utf8), original, "空结果不改文件")
        }
    }

    private static func testProviderPartitionAndReport() {
        withConfig { path in
            let existing = """
            {
              "models": [
                {"id":"old","vendor":"Custom A"},
                {"id":"foreign","vendor":"Other","apiKey":"manual"}
              ]
            }
            """
            try! existing.write(toFile: path, atomically: true, encoding: .utf8)
            let report = try! WorkBuddyAdapter.write(models: [model()], profile: profile())
            Assert.eq(report.written, 1, "written 计数")
            Assert.eq(report.preserved, 1, "preserved 计数")

            let data = try! Data(contentsOf: URL(fileURLWithPath: path))
            let object = try! JSONSerialization.jsonObject(with: data) as! [String: Any]
            let rows = object["models"] as! [[String: Any]]
            Assert.eq(rows.count, 2, "分区合并后的条目数")
            Assert.isTrue(rows.contains { $0["id"] as? String == "foreign" }, "其他供应商保留")
            Assert.isTrue(rows.contains {
                $0["id"] as? String == "model-a" && $0["providerId"] as? String == "custom-a"
            }, "本供应商按 providerId 写入")
            Assert.isFalse(rows.contains { $0["id"] as? String == "old" }, "旧条目被替换")
        }
    }

    private static func testInvalidExistingFileIsNotOverwritten() {
        withConfig { path in
            let broken = "{ not-json"
            try! broken.write(toFile: path, atomically: true, encoding: .utf8)
            Assert.throwsError({
                try WorkBuddyAdapter.write(models: [model()], profile: profile())
            }, "损坏的 models.json 拒绝覆盖")
            Assert.eq(
                try! String(contentsOfFile: path, encoding: .utf8),
                broken,
                "损坏的 models.json 保持原样"
            )
        }
    }

    private static func testTopLevelArrayFormatIsPreserved() {
        withConfig { path in
            let existing = """
            [
              {"id":"old","vendor":"Custom A"},
              {"id":"foreign","vendor":"Other","apiKey":"manual"}
            ]
            """
            try! existing.write(toFile: path, atomically: true, encoding: .utf8)

            let report: WorkBuddyReport
            do {
                report = try WorkBuddyAdapter.write(models: [model()], profile: profile())
            } catch {
                Assert.failures.append("顶层数组格式应支持写入：\(error)")
                return
            }
            Assert.eq(report.written, 1, "顶层数组 written 计数")
            Assert.eq(report.preserved, 1, "顶层数组 preserved 计数")

            let data = try! Data(contentsOf: URL(fileURLWithPath: path))
            let rows = try! JSONSerialization.jsonObject(with: data) as! [[String: Any]]
            Assert.eq(rows.count, 2, "顶层数组条目数")
            Assert.isTrue(rows.contains { $0["id"] as? String == "foreign" }, "顶层数组保留 foreign")
            Assert.isTrue(rows.contains {
                $0["id"] as? String == "model-a" && $0["providerId"] as? String == "custom-a"
            }, "顶层数组写入本供应商")
            Assert.isFalse(rows.contains { $0["id"] as? String == "old" }, "顶层数组替换旧条目")
        }
    }

    private static func testBackupRetention() {
        withConfig { path in
            let initial = #"{"models":[]}"#
            try! initial.write(toFile: path, atomically: true, encoding: .utf8)
            for _ in 0..<7 {
                _ = try! WorkBuddyAdapter.write(models: [model()], profile: profile())
                Thread.sleep(forTimeInterval: 0.004)
            }
            let directory = (path as NSString).deletingLastPathComponent
            let backups = try! FileManager.default.contentsOfDirectory(atPath: directory)
                .filter { $0.hasPrefix("models.json.bak-") }
            Assert.isTrue(backups.count <= 5, "备份最多保留 5 份")
            Assert.isTrue(backups.count > 0, "至少保留一份备份")
        }
    }

    private static func testPresetSuffixUsesKind() {
        var preset = ProviderProfile.opencodeGo
        preset.id = "preset-alias"
        let entry = WorkBuddyAdapter.makeEntry(model: model(), profile: preset)
        Assert.eq(entry["name"] as? String, "Model A (Go)", "preset 按 kind 加 Go 后缀")
        Assert.eq(entry["apiKey"] as? String, "bridge", "客户端只拿占位 key")
    }

    private static func makeAppBundle(in directory: String, identifier: String?) throws {
        let contents = directory + "/WorkBuddy.app/Contents"
        try FileManager.default.createDirectory(atPath: contents, withIntermediateDirectories: true)
        guard let identifier = identifier else { return }
        let plist = """
        <?xml version="1.0" encoding="UTF-8"?>
        <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
        <plist version="1.0">
        <dict>
            <key>CFBundleIdentifier</key>
            <string>\(identifier)</string>
        </dict>
        </plist>
        """
        try plist.write(toFile: contents + "/Info.plist", atomically: true, encoding: .utf8)
    }

    private static func testInstallationDetection() {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-install-\(UUID().uuidString)").path
        defer { try? FileManager.default.removeItem(atPath: root) }

        let matching = root + "/matching"
        try! makeAppBundle(in: matching, identifier: "com.tencent.workbuddy.mac")
        Assert.isTrue(
            WorkBuddyAdapter.isInstalled(applicationsDirectories: [matching]),
            "匹配 Bundle ID 时判定为已安装"
        )

        let other = root + "/other"
        try! makeAppBundle(in: other, identifier: "com.example.other")
        Assert.isFalse(
            WorkBuddyAdapter.isInstalled(applicationsDirectories: [other]),
            "同名但 Bundle ID 不匹配时判定为未安装"
        )

        let broken = root + "/broken"
        try! FileManager.default.createDirectory(
            atPath: broken + "/WorkBuddy.app/Contents",
            withIntermediateDirectories: true
        )
        Assert.isTrue(
            WorkBuddyAdapter.isInstalled(applicationsDirectories: [broken]),
            "App 存在但元数据读不出时宽松放行"
        )

        let empty = root + "/empty"
        Assert.isFalse(
            WorkBuddyAdapter.isInstalled(applicationsDirectories: [empty]),
            "目录为空时判定为未安装"
        )
    }

    private static func testRestoreRemovesManagedEntriesAndKeepsForeign() {
        withConfig { path in
            let existing = """
            {"models":[
              {"id":"go","providerId":"opencode-go","vendor":"OpenCode Go"},
              {"id":"foreign","providerId":"other","vendor":"Other"},
              {"id":"go-legacy","vendor":"OpenCode Go"}
            ]}
            """
            try! existing.write(toFile: path, atomically: true, encoding: .utf8)

            let removed = try! WorkBuddyAdapter.restoreByRemovingManagedEntries()
            Assert.eq(removed, 2, "还原应移除 providerId 与旧 vendor 两种 Go 条目")

            let object = try! JSONSerialization.jsonObject(
                with: Data(contentsOf: URL(fileURLWithPath: path))
            ) as! [String: Any]
            let rows = object["models"] as! [[String: Any]]
            Assert.eq(rows.count, 1, "还原后仅保留其他供应商")
            Assert.eq(rows[0]["id"] as? String, "foreign", "其他供应商条目应保留")
        }
    }

    private static func testRestoreRemovesLegacyVendorRows() {
        withConfig { path in
            let existing = #"{"models":[{"id":"legacy","vendor":"OpenCode Go"}]}"#
            try! existing.write(toFile: path, atomically: true, encoding: .utf8)

            let removed = try! WorkBuddyAdapter.restoreByRemovingManagedEntries()
            Assert.eq(removed, 1, "无 providerId 的旧 vendor 条目也应被移除")
            let object = try! JSONSerialization.jsonObject(
                with: Data(contentsOf: URL(fileURLWithPath: path))
            ) as! [String: Any]
            let rows = object["models"] as! [[String: Any]]
            Assert.eq(rows.count, 0, "移除后对象形状保留为空 models")
        }
    }

    private static func testRestorePreservesTopLevelArrayShape() {
        withConfig { path in
            let existing = """
            [
              {"id":"go","providerId":"opencode-go","vendor":"OpenCode Go"},
              {"id":"foreign","providerId":"other","vendor":"Other"}
            ]
            """
            try! existing.write(toFile: path, atomically: true, encoding: .utf8)

            _ = try! WorkBuddyAdapter.restoreByRemovingManagedEntries()
            let rows = try! JSONSerialization.jsonObject(
                with: Data(contentsOf: URL(fileURLWithPath: path))
            ) as! [[String: Any]]
            Assert.eq(rows.count, 1, "顶层数组形状应保留")
            Assert.eq(rows[0]["id"] as? String, "foreign", "顶层数组还原后保留其他供应商")
        }
    }

    private static func testRestoreCreatesSafetyBackup() {
        withConfig { path in
            let current = #"{"models":[{"id":"go","providerId":"opencode-go"}]}"#
            try! current.write(toFile: path, atomically: true, encoding: .utf8)

            _ = try! WorkBuddyAdapter.restoreByRemovingManagedEntries()

            let directory = (path as NSString).deletingLastPathComponent
            let backups = try! FileManager.default.contentsOfDirectory(atPath: directory)
                .filter { $0.hasPrefix("models.json.bak-") }
            Assert.eq(backups.count, 1, "还原前应生成安全备份")
            let safety = try! String(
                contentsOfFile: directory + "/" + backups[0],
                encoding: .utf8
            )
            Assert.eq(safety, current, "安全备份应保留还原前的文件内容")
        }
    }

    private static func testRestoreWithoutManagedEntriesThrows() {
        withConfig { path in
            let current = #"{"models":[{"id":"foreign","providerId":"other"}]}"#
            try! current.write(toFile: path, atomically: true, encoding: .utf8)
            Assert.throwsError({
                _ = try WorkBuddyAdapter.restoreByRemovingManagedEntries()
            }, "没有 Go 条目时应拒绝还原")
            Assert.eq(
                try! String(contentsOfFile: path, encoding: .utf8),
                current,
                "无 Go 条目时不得改动 models.json"
            )
        }
    }

    private static func testRestoreWithMissingFileThrows() {
        withConfig { path in
            Assert.throwsError({
                _ = try WorkBuddyAdapter.restoreByRemovingManagedEntries()
            }, "文件不存在时应报错")
        }
    }

    private static func testHasManagedEntries() {
        withConfig { path in
            Assert.isFalse(
                WorkBuddyAdapter.hasManagedEntries(),
                "文件不存在时菜单应置灰"
            )
            try! #"{"models":[{"id":"foreign","providerId":"other"}]}"#
                .write(toFile: path, atomically: true, encoding: .utf8)
            Assert.isFalse(
                WorkBuddyAdapter.hasManagedEntries(),
                "只有其他供应商时菜单应置灰"
            )
            try! #"{"models":[{"id":"go","providerId":"opencode-go"}]}"#
                .write(toFile: path, atomically: true, encoding: .utf8)
            Assert.isTrue(
                WorkBuddyAdapter.hasManagedEntries(),
                "存在 Go 条目时菜单应可用"
            )
        }
    }
}
