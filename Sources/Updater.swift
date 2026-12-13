import Foundation

enum InstallLocation: Equatable {
    case ok
    case blocked(String)
}

enum Updater {
    static let expectedBundleID = "com.xiang.goforbuddy"
    static let updaterLog: String = Const.logDir + "/updater.log"

    static func checkInstallLocation(
        bundlePath: String,
        isWritable: (String) -> Bool = FileManager.default.isWritableFile(atPath:)
    ) -> InstallLocation {
        let normalizedURL = URL(fileURLWithPath: bundlePath).standardizedFileURL
        guard normalizedURL.pathExtension == "app" else {
            return .blocked("当前不是从 GoForBuddy.app 运行，请手动下载新版本")
        }

        let normalizedPath = normalizedURL.path
        if normalizedPath.contains("/AppTranslocation/") || normalizedPath.hasPrefix("/Volumes/") {
            return .blocked("请先把 GoForBuddy.app 拖到\"应用程序\"文件夹再升级")
        }

        let parentPath = normalizedURL.deletingLastPathComponent().path
        guard isWritable(normalizedPath) && isWritable(parentPath) else {
            return .blocked("程序所在目录不可写，请手动下载新版本")
        }
        return .ok
    }

    static func verifyBundleIdentity(app: URL, expectedVersion: AppVersion) throws {
        let plistURL = app.appendingPathComponent("Contents/Info.plist")
        let plistData: Data
        do {
            plistData = try Data(contentsOf: plistURL)
        } catch {
            throw UpdateError.install("无法读取新版本 Info.plist")
        }

        guard let raw = try? PropertyListSerialization.propertyList(
            from: plistData,
            options: [],
            format: nil
        ) as? [String: Any] else {
            throw UpdateError.install("无法解析新版本 Info.plist")
        }

        guard let bundleID = raw["CFBundleIdentifier"] as? String,
              bundleID == expectedBundleID else {
            throw UpdateError.install("新版本 Bundle ID 不匹配")
        }

        guard let shortVersion = raw["CFBundleShortVersionString"] as? String,
              shortVersion == expectedVersion.description else {
            throw UpdateError.install("新版本版本号不匹配")
        }
    }

    static func stageApp(fromDMG dmg: URL, into dir: URL) throws -> URL {
        let fm = FileManager.default
        let mountPoint = dir.appendingPathComponent("mnt")
        do {
            try fm.createDirectory(at: mountPoint, withIntermediateDirectories: true)
        } catch {
            throw UpdateError.io(SensitiveData.redact(error.localizedDescription))
        }

        let attach = runProcess(
            "/usr/bin/hdiutil",
            ["attach", dmg.path, "-nobrowse", "-readonly", "-noautoopen", "-mountpoint", mountPoint.path]
        )
        guard attach.status == 0 else {
            throw UpdateError.install("挂载安装包失败")
        }
        defer {
            _ = runProcess("/usr/bin/hdiutil", ["detach", mountPoint.path, "-force"])
        }

        let mountedApp = mountPoint.appendingPathComponent("GoForBuddy.app")
        var isDir: ObjCBool = false
        guard fm.fileExists(atPath: mountedApp.path, isDirectory: &isDir), isDir.boolValue else {
            throw UpdateError.install("安装包内未找到 GoForBuddy.app")
        }

        let stagedApp = dir.appendingPathComponent("GoForBuddy.app")
        try? fm.removeItem(at: stagedApp)
        let copy = runProcess("/usr/bin/ditto", [mountedApp.path, stagedApp.path])
        guard copy.status == 0 else {
            try? fm.removeItem(at: stagedApp)
            throw UpdateError.install("解压新版本应用失败")
        }
        return stagedApp
    }

    static func teamIdentifier(ofApp app: URL) -> String? {
        let result = runProcess(
            "/usr/bin/codesign",
            ["-dv", "--verbose=2", app.path],
            captureStderr: true
        )
        guard result.status == 0 else { return nil }
        for line in result.stderr.components(separatedBy: .newlines) {
            let trimmed = line.trimmingCharacters(in: .whitespacesAndNewlines)
            if trimmed.hasPrefix("TeamIdentifier=") {
                let value = String(trimmed.dropFirst("TeamIdentifier=".count))
                    .trimmingCharacters(in: .whitespacesAndNewlines)
                if value.isEmpty || value == "not set" {
                    return nil
                }
                return value
            }
        }
        return nil
    }

    static func verifySignature(
        dmg: URL,
        newApp: URL,
        currentApp: URL,
        expectedVersion: AppVersion
    ) throws {
        try verifyBundleIdentity(app: newApp, expectedVersion: expectedVersion)

        let appSign = runProcess("/usr/bin/codesign", ["--verify", "--deep", "--strict", newApp.path])
        guard appSign.status == 0 else {
            throw UpdateError.install("新版本签名校验失败")
        }

        if let currentTeam = teamIdentifier(ofApp: currentApp) {
            let dmgSign = runProcess("/usr/bin/codesign", ["--verify", "--strict", dmg.path])
            guard dmgSign.status == 0 else {
                throw UpdateError.install("新版本未通过 Gatekeeper 校验")
            }

            let gatekeeper = runProcess(
                "/usr/sbin/spctl",
                ["-a", "-t", "open", "--context", "context:primary-signature", dmg.path]
            )
            guard gatekeeper.status == 0 else {
                throw UpdateError.install("新版本未通过 Gatekeeper 校验")
            }

            guard teamIdentifier(ofApp: newApp) == currentTeam else {
                throw UpdateError.install("新版本签名者与当前版本不一致")
            }
        }
    }

    static func helperScript(
        pid: Int32,
        staged: URL,
        target: URL,
        cleanupDir: URL,
        logPath: String,
        openCommand: String = "/usr/bin/open",
        maxWaitSteps: Int = 150
    ) -> String {
        let normalizedTarget = target.standardizedFileURL
        let parentDir = normalizedTarget.deletingLastPathComponent().path
        let name = normalizedTarget.lastPathComponent
        let newPath = (parentDir as NSString).appendingPathComponent(".\(name).new")
        let oldPath = (parentDir as NSString).appendingPathComponent(".\(name).old")
        let steps = max(1, maxWaitSteps)

        return """
        #!/bin/bash
        set -u
        umask 077
        trap '' HUP
        PATH="/usr/bin:/bin:/usr/sbin:/sbin:${PATH:-}"
        PID=\(pid)
        MAX_WAIT_STEPS=\(steps)
        STAGED=\(shellQuote(staged.standardizedFileURL.path))
        TARGET=\(shellQuote(normalizedTarget.path))
        NEW=\(shellQuote(newPath))
        OLD=\(shellQuote(oldPath))
        CLEANUP=\(shellQuote(cleanupDir.standardizedFileURL.path))
        LOG=\(shellQuote(logPath))
        OPEN=\(shellQuote(openCommand))
        mkdir -p "$(dirname "$LOG")"
        log() { echo "[$(date '+%Y-%m-%d %H:%M:%S')] $*" >> "$LOG"; }
        cleanup() { rm -rf "$CLEANUP"; }
        trap cleanup EXIT
        for _ in $(seq 1 "$MAX_WAIT_STEPS"); do kill -0 "$PID" 2>/dev/null || break; sleep 0.2; done
        if kill -0 "$PID" 2>/dev/null; then log "升级失败：旧进程未退出"; exit 1; fi
        [ -d "$STAGED" ] || { log "升级失败：未找到新版本"; exit 1; }
        rm -rf "$NEW" "$OLD"
        ditto "$STAGED" "$NEW" || { log "升级失败：复制新版本失败"; rm -rf "$NEW"; exit 1; }
        mv "$TARGET" "$OLD" || { log "升级失败：无法移动旧版本"; rm -rf "$NEW"; exit 1; }
        if ! mv "$NEW" "$TARGET"; then mv "$OLD" "$TARGET"; log "升级失败：已回滚"; exit 1; fi
        rm -rf "$OLD" "$CLEANUP"
        trap - EXIT
        log "升级完成"
        "$OPEN" -n "$TARGET"
        """
    }

    static func launchHelper(script: String, in dir: URL) throws {
        let scriptURL = dir.appendingPathComponent("upgrade.sh")
        do {
            try Data(script.utf8).write(to: scriptURL, options: .atomic)
            try FileManager.default.setAttributes(
                [.posixPermissions: 0o700],
                ofItemAtPath: scriptURL.path
            )
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/bin/bash")
            process.arguments = [scriptURL.path]
            process.standardInput = FileHandle.nullDevice
            process.standardOutput = FileHandle.nullDevice
            process.standardError = FileHandle.nullDevice
            try process.run()
        } catch {
            throw UpdateError.install("启动升级进程失败：\(SensitiveData.redact(error.localizedDescription))")
        }
    }

    private static func shellQuote(_ value: String) -> String {
        "'" + value.replacingOccurrences(of: "'", with: "'\\''") + "'"
    }

    private static func runProcess(
        _ executable: String,
        _ arguments: [String],
        captureStderr: Bool = false
    ) -> (status: Int32, stderr: String) {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: executable)
        process.arguments = arguments
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = FileHandle.nullDevice
        let stderrPipe = captureStderr ? Pipe() : nil
        if let stderrPipe = stderrPipe {
            process.standardError = stderrPipe
        } else {
            process.standardError = FileHandle.nullDevice
        }
        do {
            try process.run()
        } catch {
            return (-1, error.localizedDescription)
        }
        let errData = stderrPipe?.fileHandleForReading.readDataToEndOfFile() ?? Data()
        process.waitUntilExit()
        let errText = String(data: errData, encoding: .utf8) ?? ""
        return (process.terminationStatus, errText)
    }
}
