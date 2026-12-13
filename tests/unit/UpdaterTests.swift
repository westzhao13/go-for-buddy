import Darwin
import Foundation

enum UpdaterTests {
    static func run() {
        testLocationBlocksNonAppPath()
        testLocationBlocksTranslocation()
        testLocationBlocksVolumes()
        testLocationBlocksUnwritableParentOrBundle()
        testLocationOK()
        testVerifyBundleIdentity()
        testHelperScriptSwapsApp()
        testHelperScriptKeepsOldWhenStagedMissing()
        testHelperScriptAbortsIfOldPidStaysAlive()
        testHelperScriptHandlesSpacesAndCustomName()
        testLaunchHelperRunsDetachedSwap()
        testTeamIdentifierOfAdHocApp()
    }

    private static func testLocationBlocksNonAppPath() {
        let loc = Updater.checkInstallLocation(
            bundlePath: "/usr/local/bin",
            isWritable: { _ in true }
        )
        Assert.eq(
            loc,
            .blocked("当前不是从 GoForBuddy.app 运行，请手动下载新版本"),
            "非 .app 路径应被拦截"
        )
    }

    private static func testLocationBlocksTranslocation() {
        let loc = Updater.checkInstallLocation(
            bundlePath: "/private/var/folders/xx/AppTranslocation/ABC/d/GoForBuddy.app",
            isWritable: { _ in true }
        )
        Assert.eq(
            loc,
            .blocked("请先把 GoForBuddy.app 拖到\"应用程序\"文件夹再升级"),
            "AppTranslocation 路径应被拦截"
        )
    }

    private static func testLocationBlocksVolumes() {
        let loc = Updater.checkInstallLocation(
            bundlePath: "/Volumes/Go for Buddy/GoForBuddy.app",
            isWritable: { _ in true }
        )
        Assert.eq(
            loc,
            .blocked("请先把 GoForBuddy.app 拖到\"应用程序\"文件夹再升级"),
            "/Volumes/ 挂载卷路径应被拦截"
        )
    }

    private static func testLocationBlocksUnwritableParentOrBundle() {
        let bundle = "/Applications/GoForBuddy.app"
        let parent = "/Applications"

        let parentBlocked = Updater.checkInstallLocation(
            bundlePath: bundle,
            isWritable: { path in path != parent }
        )
        Assert.eq(
            parentBlocked,
            .blocked("程序所在目录不可写，请手动下载新版本"),
            "父目录不可写应被拦截"
        )

        let bundleBlocked = Updater.checkInstallLocation(
            bundlePath: bundle,
            isWritable: { path in path != bundle }
        )
        Assert.eq(
            bundleBlocked,
            .blocked("程序所在目录不可写，请手动下载新版本"),
            "应用包本体不可写应被拦截"
        )
    }

    private static func testLocationOK() {
        let loc = Updater.checkInstallLocation(
            bundlePath: "/Applications/GoForBuddy.app",
            isWritable: { _ in true }
        )
        Assert.eq(loc, .ok, "位于 /Applications 且父与包均可写应返回 ok")
    }

    private static func makeMinimalApp(in dir: URL, bundleID: String, version: String) -> URL {
        let app = dir.appendingPathComponent("GoForBuddy.app")
        let contents = app.appendingPathComponent("Contents")
        try! FileManager.default.createDirectory(at: contents, withIntermediateDirectories: true)
        let plist: [String: Any] = [
            "CFBundleIdentifier": bundleID,
            "CFBundleShortVersionString": version,
        ]
        let data = try! PropertyListSerialization.data(
            fromPropertyList: plist,
            format: .xml,
            options: 0
        )
        try! data.write(to: contents.appendingPathComponent("Info.plist"))
        return app
    }

    private static func testVerifyBundleIdentity() {
        let base = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-identity-\(UUID().uuidString)")
        try! FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: base) }

        let expectedVersion = AppVersion("0.5.0")!

        // 1. 匹配通过
        let okDir = base.appendingPathComponent("ok")
        let okApp = makeMinimalApp(in: okDir, bundleID: Updater.expectedBundleID, version: "0.5.0")
        do {
            try Updater.verifyBundleIdentity(app: okApp, expectedVersion: expectedVersion)
        } catch {
            Assert.isTrue(false, "匹配的 Info.plist 不应抛错：\(error)")
        }

        // 2. Bundle ID 不匹配抛 .install
        let badIDDir = base.appendingPathComponent("bad-id")
        let badIDApp = makeMinimalApp(in: badIDDir, bundleID: "com.evil.fake", version: "0.5.0")
        do {
            try Updater.verifyBundleIdentity(app: badIDApp, expectedVersion: expectedVersion)
            Assert.isTrue(false, "Bundle ID 不匹配应抛错")
        } catch let error as UpdateError {
            if case .install = error {
                // ok
            } else {
                Assert.isTrue(false, "Bundle ID 不匹配应抛 .install，实际：\(error)")
            }
        } catch {
            Assert.isTrue(false, "Bundle ID 不匹配应抛 UpdateError.install，实际：\(error)")
        }

        // 3. 版本号不匹配抛 .install
        let badVerDir = base.appendingPathComponent("bad-ver")
        let badVerApp = makeMinimalApp(in: badVerDir, bundleID: Updater.expectedBundleID, version: "0.4.9")
        do {
            try Updater.verifyBundleIdentity(app: badVerApp, expectedVersion: expectedVersion)
            Assert.isTrue(false, "版本号不匹配应抛错")
        } catch let error as UpdateError {
            if case .install = error {
                // ok
            } else {
                Assert.isTrue(false, "版本号不匹配应抛 .install，实际：\(error)")
            }
        } catch {
            Assert.isTrue(false, "版本号不匹配应抛 UpdateError.install，实际：\(error)")
        }
    }

    private static func runBash(_ script: String) -> Int32 {
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: "/bin/bash")
        proc.arguments = ["-c", script]
        proc.standardInput = FileHandle.nullDevice
        proc.standardOutput = FileHandle.nullDevice
        proc.standardError = FileHandle.nullDevice
        try! proc.run()
        proc.waitUntilExit()
        return proc.terminationStatus
    }

    private static func deadPID() -> Int32 {
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: "/usr/bin/true")
        proc.standardInput = FileHandle.nullDevice
        proc.standardOutput = FileHandle.nullDevice
        proc.standardError = FileHandle.nullDevice
        try! proc.run()
        proc.waitUntilExit()
        return proc.processIdentifier
    }

    private static func testHelperScriptSwapsApp() {
        let base = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-swap-ok-\(UUID().uuidString)")
        try! FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: base) }

        let targetParent = base.appendingPathComponent("apps")
        let targetApp = targetParent.appendingPathComponent("GoForBuddy.app")
        let cleanupDir = base.appendingPathComponent("tmp-update")
        let stagedApp = cleanupDir.appendingPathComponent("GoForBuddy.app")
        let logPath = base.appendingPathComponent("logs/updater.log").path

        try! FileManager.default.createDirectory(at: targetApp, withIntermediateDirectories: true)
        try! FileManager.default.createDirectory(at: stagedApp, withIntermediateDirectories: true)
        try! "old".write(to: targetApp.appendingPathComponent("marker"), atomically: true, encoding: .utf8)
        try! "new".write(to: stagedApp.appendingPathComponent("marker"), atomically: true, encoding: .utf8)

        let script = Updater.helperScript(
            pid: deadPID(),
            staged: stagedApp,
            target: targetApp,
            cleanupDir: cleanupDir,
            logPath: logPath,
            openCommand: "/usr/bin/true",
            maxWaitSteps: 5
        )

        let exitCode = runBash(script)
        Assert.eq(exitCode, 0, "正常替换脚本应返回 0")
        Assert.eq(
            try? String(contentsOf: targetApp.appendingPathComponent("marker"), encoding: .utf8),
            "new",
            "替换后目标包内容应为 new"
        )
        Assert.isFalse(
            FileManager.default.fileExists(atPath: targetParent.appendingPathComponent(".GoForBuddy.app.old").path),
            "替换后不应残留 .old"
        )
        Assert.isFalse(
            FileManager.default.fileExists(atPath: targetParent.appendingPathComponent(".GoForBuddy.app.new").path),
            "替换后不应残留 .new"
        )
        Assert.isFalse(
            FileManager.default.fileExists(atPath: cleanupDir.path),
            "替换后应删除 cleanupDir"
        )

        let attrs = try? FileManager.default.attributesOfItem(atPath: logPath)
        let perms = (attrs?[.posixPermissions] as? NSNumber)?.intValue
        Assert.eq(perms.map { $0 & 0o777 }, 0o600, "updater.log 权限应为 0600")
        let logText = (try? String(contentsOfFile: logPath, encoding: .utf8)) ?? ""
        Assert.isTrue(logText.contains("升级完成"), "日志应包含升级完成")
    }

    private static func testHelperScriptKeepsOldWhenStagedMissing() {
        let base = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-swap-missing-\(UUID().uuidString)")
        try! FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: base) }

        let targetApp = base.appendingPathComponent("apps/GoForBuddy.app")
        let cleanupDir = base.appendingPathComponent("tmp-update")
        let missingStaged = cleanupDir.appendingPathComponent("GoForBuddy.app")
        let logPath = base.appendingPathComponent("logs/updater.log").path

        try! FileManager.default.createDirectory(at: targetApp, withIntermediateDirectories: true)
        try! FileManager.default.createDirectory(at: cleanupDir, withIntermediateDirectories: true)
        try! "old".write(to: targetApp.appendingPathComponent("marker"), atomically: true, encoding: .utf8)

        let script = Updater.helperScript(
            pid: deadPID(),
            staged: missingStaged,
            target: targetApp,
            cleanupDir: cleanupDir,
            logPath: logPath,
            openCommand: "/usr/bin/true",
            maxWaitSteps: 5
        )

        let exitCode = runBash(script)
        Assert.isTrue(exitCode != 0, "暂存包缺失时脚本应返回非 0")
        Assert.eq(
            try? String(contentsOf: targetApp.appendingPathComponent("marker"), encoding: .utf8),
            "old",
            "暂存包缺失时应保留旧版本"
        )
        Assert.isFalse(
            FileManager.default.fileExists(atPath: cleanupDir.path),
            "失败路径也应清理 cleanupDir"
        )
        let logText = (try? String(contentsOfFile: logPath, encoding: .utf8)) ?? ""
        Assert.isTrue(logText.contains("升级失败"), "日志应记录升级失败")
    }

    private static func testHelperScriptAbortsIfOldPidStaysAlive() {
        let base = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-swap-timeout-\(UUID().uuidString)")
        try! FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: base) }

        let targetApp = base.appendingPathComponent("apps/GoForBuddy.app")
        let cleanupDir = base.appendingPathComponent("tmp-update")
        let stagedApp = cleanupDir.appendingPathComponent("GoForBuddy.app")
        let logPath = base.appendingPathComponent("logs/updater.log").path

        try! FileManager.default.createDirectory(at: targetApp, withIntermediateDirectories: true)
        try! FileManager.default.createDirectory(at: stagedApp, withIntermediateDirectories: true)
        try! "old".write(to: targetApp.appendingPathComponent("marker"), atomically: true, encoding: .utf8)
        try! "new".write(to: stagedApp.appendingPathComponent("marker"), atomically: true, encoding: .utf8)

        let sleeper = Process()
        sleeper.executableURL = URL(fileURLWithPath: "/bin/sleep")
        sleeper.arguments = ["5"]
        sleeper.standardInput = FileHandle.nullDevice
        sleeper.standardOutput = FileHandle.nullDevice
        sleeper.standardError = FileHandle.nullDevice
        try! sleeper.run()
        defer {
            if sleeper.isRunning {
                sleeper.terminate()
            }
            sleeper.waitUntilExit()
        }

        let script = Updater.helperScript(
            pid: sleeper.processIdentifier,
            staged: stagedApp,
            target: targetApp,
            cleanupDir: cleanupDir,
            logPath: logPath,
            openCommand: "/usr/bin/true",
            maxWaitSteps: 2
        )

        let exitCode = runBash(script)
        Assert.isTrue(exitCode != 0, "旧进程超时未退出应返回非 0")
        Assert.eq(
            try? String(contentsOf: targetApp.appendingPathComponent("marker"), encoding: .utf8),
            "old",
            "旧进程超时未退出应保留旧版本"
        )
        Assert.isFalse(
            FileManager.default.fileExists(atPath: cleanupDir.path),
            "旧进程超时失败也应清理 cleanupDir"
        )
        let logText = (try? String(contentsOfFile: logPath, encoding: .utf8)) ?? ""
        Assert.isTrue(logText.contains("旧进程未退出"), "日志应记录旧进程未退出")
    }

    private static func testHelperScriptHandlesSpacesAndCustomName() {
        let base = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-swap-space-\(UUID().uuidString)")
        try! FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: base) }

        let targetParent = base.appendingPathComponent("with space")
        let targetApp = targetParent.appendingPathComponent("GoForBuddy 2.app")
        let cleanupDir = base.appendingPathComponent("tmp dir")
        let stagedApp = cleanupDir.appendingPathComponent("GoForBuddy.app")
        let logPath = base.appendingPathComponent("log dir/updater.log").path

        try! FileManager.default.createDirectory(at: targetApp, withIntermediateDirectories: true)
        try! FileManager.default.createDirectory(at: stagedApp, withIntermediateDirectories: true)
        try! "old".write(to: targetApp.appendingPathComponent("marker"), atomically: true, encoding: .utf8)
        try! "new".write(to: stagedApp.appendingPathComponent("marker"), atomically: true, encoding: .utf8)

        let script = Updater.helperScript(
            pid: deadPID(),
            staged: stagedApp,
            target: targetApp,
            cleanupDir: cleanupDir,
            logPath: logPath,
            openCommand: "/usr/bin/true",
            maxWaitSteps: 5
        )

        let exitCode = runBash(script)
        Assert.eq(exitCode, 0, "带空格与自定义包名替换应成功")
        Assert.eq(
            try? String(contentsOf: targetApp.appendingPathComponent("marker"), encoding: .utf8),
            "new",
            "自定义包名替换后内容应为 new"
        )
        Assert.isFalse(
            FileManager.default.fileExists(atPath: targetParent.appendingPathComponent(".GoForBuddy 2.app.old").path),
            "自定义包名替换后不应残留 .old"
        )
        Assert.isFalse(
            FileManager.default.fileExists(atPath: targetParent.appendingPathComponent(".GoForBuddy 2.app.new").path),
            "自定义包名替换后不应残留 .new"
        )
        Assert.isFalse(
            FileManager.default.fileExists(atPath: cleanupDir.path),
            "带空格 cleanupDir 应被删除"
        )
    }

    private static func testLaunchHelperRunsDetachedSwap() {
        let base = FileManager.default.temporaryDirectory
            .appendingPathComponent("goforbuddy-launch-helper-\(UUID().uuidString)")
        try! FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: base) }

        let targetApp = base.appendingPathComponent("apps/GoForBuddy.app")
        let cleanupDir = base.appendingPathComponent("tmp-update")
        let stagedApp = cleanupDir.appendingPathComponent("GoForBuddy.app")
        let logPath = base.appendingPathComponent("logs/updater.log").path

        try! FileManager.default.createDirectory(at: targetApp, withIntermediateDirectories: true)
        try! FileManager.default.createDirectory(at: stagedApp, withIntermediateDirectories: true)
        try! "old".write(to: targetApp.appendingPathComponent("marker"), atomically: true, encoding: .utf8)
        try! "new".write(to: stagedApp.appendingPathComponent("marker"), atomically: true, encoding: .utf8)

        let script = Updater.helperScript(
            pid: deadPID(),
            staged: stagedApp,
            target: targetApp,
            cleanupDir: cleanupDir,
            logPath: logPath,
            openCommand: "/usr/bin/true",
            maxWaitSteps: 5
        )

        do {
            try Updater.launchHelper(script: script, in: cleanupDir)
        } catch {
            Assert.isTrue(false, "launchHelper 不应失败：\(error)")
            return
        }

        let deadline = Date().addingTimeInterval(3)
        while Date() < deadline {
            if let text = try? String(contentsOf: targetApp.appendingPathComponent("marker"), encoding: .utf8),
               text == "new",
               !FileManager.default.fileExists(atPath: cleanupDir.path) {
                break
            }
            Thread.sleep(forTimeInterval: 0.05)
        }

        Assert.eq(
            try? String(contentsOf: targetApp.appendingPathComponent("marker"), encoding: .utf8),
            "new",
            "launchHelper 分离进程应完成应用替换"
        )
        Assert.isFalse(
            FileManager.default.fileExists(atPath: cleanupDir.path),
            "launchHelper 完成后应连同 upgrade.sh 一并清理 cleanupDir"
        )
    }

    private static func testTeamIdentifierOfAdHocApp() {
        let builtApp = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("build/GoForBuddy.app")
        guard FileManager.default.fileExists(atPath: builtApp.path) else {
            return
        }
        Assert.eq(Updater.teamIdentifier(ofApp: builtApp), nil, "ad-hoc 签名应用的 TeamIdentifier 应为 nil")
    }
}
