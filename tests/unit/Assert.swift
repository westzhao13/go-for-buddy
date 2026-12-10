import Foundation

enum Assert {
    static var failures: [String] = []

    static func eq<T: Equatable>(_ actual: T, _ expected: T, _ label: String) {
        if actual != expected {
            failures.append("\(label): 期望 \(expected)，实际 \(actual)")
        }
    }

    static func isTrue(_ value: Bool, _ label: String) {
        if !value {
            failures.append("\(label): 期望 true")
        }
    }

    static func isFalse(_ value: Bool, _ label: String) {
        if value {
            failures.append("\(label): 期望 false")
        }
    }

    static func notNil<T>(_ value: T?, _ label: String) {
        if value == nil {
            failures.append("\(label): 期望非 nil")
        }
    }

    static func throwsError<T>(_ body: () throws -> T, _ label: String) {
        do {
            _ = try body()
            failures.append("\(label): 期望抛错，实际成功")
        } catch {
        }
    }
}
