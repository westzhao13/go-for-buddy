import Foundation

enum Paths {
    static let appSupportDirectory = ("~/Library/Application Support/GoForBuddy" as NSString).expandingTildeInPath
    static let legacyAppSupportDirectory = ("~/Library/Application Support/ModelBar" as NSString).expandingTildeInPath
    static let logDirectory = ("~/Library/Logs/GoForBuddy" as NSString).expandingTildeInPath
    static let legacyLogDirectory = ("~/Library/Logs/modelbar" as NSString).expandingTildeInPath

    /// Copies legacy data without deleting it, so downgrading remains possible.
    static func migrateIfNeeded() {
        let fm = FileManager.default
        try? fm.createDirectory(atPath: appSupportDirectory, withIntermediateDirectories: true)
        try? fm.createDirectory(atPath: logDirectory, withIntermediateDirectories: true)

        let appFiles = [
            ("providers.json", "providers.json"),
            ("active-provider.json", "active-provider.json"),
            ("probe-cache.json", "probe-cache.json"),
        ]
        for (source, destination) in appFiles {
            copyIfMissing(
                from: legacyAppSupportDirectory + "/" + source,
                to: appSupportDirectory + "/" + destination
            )
        }

        copyIfMissing(from: legacyLogDirectory + "/modelbar.log",
                      to: logDirectory + "/goforbuddy.log")
        copyIfMissing(from: legacyLogDirectory + "/bridge.log",
                      to: logDirectory + "/bridge.log")
    }

    private static func copyIfMissing(from source: String, to destination: String) {
        let fm = FileManager.default
        guard fm.fileExists(atPath: source), !fm.fileExists(atPath: destination) else { return }
        do {
            try fm.copyItem(atPath: source, toPath: destination)
        } catch {
            fputs("Go for Buddy 迁移失败：\(source) → \(destination)：\(error)\n", stderr)
        }
    }
}
