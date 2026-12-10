import Foundation

struct GoUsageWindow: Equatable {
    let status: String?
    let percent: Double?
    let resetsAt: Date?

    var percentText: String {
        guard let percent = percent, percent.isFinite else { return "--" }
        return "\(Int(percent.rounded()))%"
    }
}

struct GoUsageSnapshot: Equatable {
    let rolling: GoUsageWindow
    let weekly: GoUsageWindow
    let monthly: GoUsageWindow
    let fetchedAt: Date

    static func parse(_ data: Data, now: Date = Date()) -> GoUsageSnapshot? {
        guard let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let usage = root["usage"] as? [String: Any],
              let rolling = window(from: usage["rolling"]),
              let weekly = window(from: usage["weekly"]),
              let monthly = window(from: usage["monthly"]) else {
            return nil
        }
        return GoUsageSnapshot(
            rolling: rolling,
            weekly: weekly,
            monthly: monthly,
            fetchedAt: now
        )
    }

    private static func window(from value: Any?) -> GoUsageWindow? {
        guard let json = value as? [String: Any] else { return nil }
        let percent = (json["percent"] as? NSNumber).map {
            min(max($0.doubleValue, 0), 100)
        }
        return GoUsageWindow(
            status: json["status"] as? String,
            percent: percent,
            resetsAt: parseDate(json["resetsAt"])
        )
    }

    private static func parseDate(_ value: Any?) -> Date? {
        if let number = value as? NSNumber {
            let raw = number.doubleValue
            let seconds = raw > 10_000_000_000 ? raw / 1_000 : raw
            return Date(timeIntervalSince1970: seconds)
        }
        guard let text = value as? String, !text.isEmpty else { return nil }
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let date = formatter.date(from: text) {
            return date
        }
        formatter.formatOptions = [.withInternetDateTime]
        return formatter.date(from: text)
    }
}

enum GoUsageError: Error, CustomStringConvertible {
    case missingKey
    case unsupportedProvider
    case badResponse
    case http(Int)
    case decode
    case network(String)

    var description: String {
        switch self {
        case .missingKey:
            return "未配置 OpenCode Go API Key"
        case .unsupportedProvider:
            return "只有 OpenCode Go 套餐支持用量查询"
        case .badResponse:
            return "用量接口响应异常"
        case .http(let status):
            return status == 401 || status == 403
                ? "用量接口鉴权失败：请检查 API Key"
                : "用量接口 HTTP \(status)"
        case .decode:
            return "用量接口返回格式无法识别"
        case .network(let message):
            return "用量接口请求失败：\(message)"
        }
    }
}

enum GoUsageClient {
    static var endpoint = URL(string: "https://opencode.ai/zen/go/v1/usage")!

    static func fetch(
        apiKey: String,
        timeout: TimeInterval = 12,
        completion: @escaping (Result<GoUsageSnapshot, GoUsageError>) -> Void
    ) {
        let key = apiKey.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !key.isEmpty else {
            completion(.failure(.missingKey))
            return
        }

        var request = URLRequest(url: endpoint)
        request.httpMethod = "GET"
        request.timeoutInterval = timeout
        request.setValue("Bearer \(key)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.setValue(
            ProviderProfile.opencodeGo.userAgent,
            forHTTPHeaderField: "User-Agent"
        )

        URLSession.shared.dataTask(with: request) { data, response, error in
            if let error = error {
                completion(.failure(.network(error.localizedDescription)))
                return
            }
            guard let http = response as? HTTPURLResponse else {
                completion(.failure(.badResponse))
                return
            }
            guard http.statusCode == 200 else {
                completion(.failure(.http(http.statusCode)))
                return
            }
            guard let data = data,
                  let snapshot = GoUsageSnapshot.parse(data) else {
                completion(.failure(.decode))
                return
            }
            completion(.success(snapshot))
        }.resume()
    }
}
