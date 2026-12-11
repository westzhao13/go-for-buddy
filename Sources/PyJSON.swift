import CryptoKit
import Foundation

// Python 兼容的 JSON 序列化 + session 派生（与 bridge.py 54-63 行逐字节对齐）。
// 共享给代理、对拍测试和模型工作流使用，避免出现两份实现。

enum PyJSON {
    static func sortKey(_ a: String, _ b: String) -> Bool {
        Array(a.utf8).lexicographicallyPrecedes(Array(b.utf8))
    }

    static func escape(_ text: String) -> String {
        var out = ""
        for scalar in text.unicodeScalars {
            switch scalar {
            case "\"": out += "\\\""
            case "\\": out += "\\\\"
            case "\u{08}": out += "\\b"
            case "\u{09}": out += "\\t"
            case "\u{0A}": out += "\\n"
            case "\u{0C}": out += "\\f"
            case "\u{0D}": out += "\\r"
            default:
                if scalar.value < 0x20 {
                    out += String(format: "\\u%04x", scalar.value)
                } else {
                    out.unicodeScalars.append(scalar)
                }
            }
        }
        return out
    }

    static func number(_ value: NSNumber) -> String {
        if CFGetTypeID(value) == CFBooleanGetTypeID() {
            return value.boolValue ? "true" : "false"
        }
        if CFNumberIsFloatType(value) {
            let double = value.doubleValue
            if double.isNaN { return "NaN" }
            if double.isInfinite { return double > 0 ? "Infinity" : "-Infinity" }
            return "\(double)"
        }
        return value.stringValue
    }

    static func dump(_ value: Any) -> String {
        if value is NSNull { return "null" }
        if let number = value as? NSNumber { return PyJSON.number(number) }
        if let text = value as? String { return "\"" + escape(text) + "\"" }
        if let array = value as? [Any] {
            return "[" + array.map(dump).joined(separator: ", ") + "]"
        }
        if let dict = value as? [String: Any] {
            let keys = dict.keys.sorted(by: sortKey)
            let parts = keys.map { "\"" + escape($0) + "\": " + dump(dict[$0]!) }
            return "{" + parts.joined(separator: ", ") + "}"
        }
        return "null"
    }

    /// Python 的 str()：模型名直接返回，缺省为 "None"
    static func pyStr(_ value: Any?) -> String {
        guard let value = value else { return "None" }
        if value is NSNull { return "None" }
        if let text = value as? String { return text }
        if let number = value as? NSNumber {
            if CFGetTypeID(number) == CFBooleanGetTypeID() {
                return number.boolValue ? "True" : "False"
            }
            return CFNumberIsFloatType(number) ? "\(number.doubleValue)" : number.stringValue
        }
        return "None"
    }

    /// 与 bridge.py session_id_from_body 完全一致
    static func sessionID(forBody body: Data) -> String {
        let seed: String
        if let object = try? JSONSerialization.jsonObject(with: body) as? [String: Any] {
            let messages = object["messages"] as? [Any] ?? []
            seed = dump(Array(messages.prefix(2))) + pyStr(object["model"])
        } else {
            let text = String(decoding: body.prefix(2000), as: UTF8.self)
            seed = text
        }
        let digest = SHA256.hash(data: Data(seed.utf8))
        let hex = digest.map { String(format: "%02x", $0) }.joined()
        return "ses_" + String(hex.prefix(24))
    }
}
