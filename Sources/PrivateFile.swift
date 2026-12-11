import Darwin
import Foundation

enum PrivateFile {
    /// `harden` 为 false 时只保证目录存在，不改权限；用于 `~/.workbuddy` 这类第三方目录。
    static func ensureDirectory(_ path: String, harden: Bool = true) throws {
        let fileManager = FileManager.default
        try fileManager.createDirectory(atPath: path, withIntermediateDirectories: true)
        guard harden else { return }
        try? fileManager.setAttributes([.posixPermissions: 0o700], ofItemAtPath: path)
    }

    /// 先建 0600 临时文件再 rename，落地文件从创建起就只有属主可读写。
    static func write(_ data: Data, to path: String, hardenDirectory: Bool = true) throws {
        let fileManager = FileManager.default
        try ensureDirectory(
            (path as NSString).deletingLastPathComponent,
            harden: hardenDirectory
        )
        let temporary = path + ".tmp-\(UUID().uuidString)"
        guard fileManager.createFile(
            atPath: temporary,
            contents: data,
            attributes: [.posixPermissions: 0o600]
        ) else {
            throw ConfigError.io("无法创建私有临时文件")
        }
        guard Darwin.rename(temporary, path) == 0 else {
            try? fileManager.removeItem(atPath: temporary)
            throw ConfigError.io("无法原子替换私有文件")
        }
        protect(path)
    }

    static func protect(_ path: String) {
        try? FileManager.default.setAttributes(
            [.posixPermissions: 0o600],
            ofItemAtPath: path
        )
    }
}
