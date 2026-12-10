import Foundation

enum WorkBuddyAdapterTests {
    static func run() {
        testEmptyResultDoesNotWrite()
        testInvalidExistingFileIsNotOverwritten()
        testProviderPartitionAndReport()
        testTopLevelArrayFormatIsPreserved()
        testBackupRetention()
        testPresetSuffixUsesKind()
    }

    private static func withConfig(_ body: (String) throws -> Void) {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-workbuddy-\(UUID().uuidString)").path
        try! FileManager.default.createDirectory(atPath: directory, withIntermediateDirectories: true)
        let path = directory + "/models.json"
        WorkBuddyAdapter.configPathOverride = path
        defer {
            WorkBuddyAdapter.configPathOverride = nil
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
}
