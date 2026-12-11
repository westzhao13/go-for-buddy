import Foundation

enum Paths {
    static let appSupportDirectory = ("~/Library/Application Support/GoForBuddy" as NSString).expandingTildeInPath
    static let legacyAppSupportDirectory = ("~/Library/Application Support/ModelBar" as NSString).expandingTildeInPath
    static let logDirectory = ("~/Library/Logs/GoForBuddy" as NSString).expandingTildeInPath
    static let legacyLogDirectory = ("~/Library/Logs/modelbar" as NSString).expandingTildeInPath

    struct MigrationRoots {
        var sourceAppSupport: String
        var sourceLogs: String
        var destinationAppSupport: String
        var destinationLogs: String

        static let live = MigrationRoots(
            sourceAppSupport: Paths.legacyAppSupportDirectory,
            sourceLogs: Paths.legacyLogDirectory,
            destinationAppSupport: Paths.appSupportDirectory,
            destinationLogs: Paths.logDirectory
        )
    }

    /// Copies legacy data without deleting it, so downgrading remains possible.
    static func migrateIfNeeded(roots: MigrationRoots = .live) {
        try? PrivateFile.ensureDirectory(roots.destinationAppSupport)
        try? PrivateFile.ensureDirectory(roots.destinationLogs)
        let legacySecrets = SensitiveData.providerSecrets(
            at: [roots.sourceAppSupport + "/providers.json"]
        )

        copyIfMissing(
            from: roots.sourceAppSupport + "/providers.json",
            to: roots.destinationAppSupport + "/providers.json"
        )
        copyIfMissing(
            from: roots.sourceAppSupport + "/active-provider.json",
            to: roots.destinationAppSupport + "/active-provider.json"
        )
        copyIfMissing(
            from: roots.sourceAppSupport + "/probe-cache.json",
            to: roots.destinationAppSupport + "/probe-cache.json",
            redact: true,
            additionalSecrets: legacySecrets
        )
        copyIfMissing(
            from: roots.sourceLogs + "/modelbar.log",
            to: roots.destinationLogs + "/goforbuddy.log",
            redact: true,
            additionalSecrets: legacySecrets
        )
        copyIfMissing(
            from: roots.sourceLogs + "/bridge.log",
            to: roots.destinationLogs + "/bridge.log",
            redact: true,
            additionalSecrets: legacySecrets
        )
    }

    private static func copyIfMissing(
        from source: String,
        to destination: String,
        redact: Bool = false,
        additionalSecrets: [String] = []
    ) {
        let fm = FileManager.default
        guard fm.fileExists(atPath: source), !fm.fileExists(atPath: destination) else { return }
        do {
            guard let data = fm.contents(atPath: source) else {
                throw ConfigError.io("无法读取迁移源文件")
            }
            let output: Data
            if redact, let text = String(data: data, encoding: .utf8) {
                output = Data(SensitiveData.redact(text, additionalSecrets: additionalSecrets).utf8)
            } else {
                output = data
            }
            try PrivateFile.write(output, to: destination)
        } catch {
            SensitiveData.writeError("Go for Buddy 迁移失败：\(source) → \(destination)：\(error)")
        }
    }
}
