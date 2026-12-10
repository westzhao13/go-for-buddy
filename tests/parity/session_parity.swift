import Foundation

@main
struct Parity {
    static func main() throws {
        let path = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "fixtures.json"
        let data = try Data(contentsOf: URL(fileURLWithPath: path))
        guard let fixtures = try JSONSerialization.jsonObject(with: data) as? [[String: Any]] else {
            FileHandle.standardError.write(Data("无法解析 fixtures\n".utf8))
            exit(2)
        }

        for item in fixtures {
            let fixtureID = item["id"] as? String ?? "?"
            guard let payload = item["payload"] as? [String: Any] else { continue }
            let body = try JSONSerialization.data(withJSONObject: payload)
            let sessionID = PyJSON.sessionID(forBody: body)
            let messages = payload["messages"] as? [Any] ?? []
            let seed = PyJSON.dump(Array(messages.prefix(2))) + PyJSON.pyStr(payload["model"])
            print("\(fixtureID)\t\(sessionID)\t\(Data(seed.utf8).base64EncodedString())")
        }
    }
}
