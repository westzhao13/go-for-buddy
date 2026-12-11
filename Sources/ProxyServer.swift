import Foundation
import Network

struct HTTPRequest {
    var method: String
    var path: String
    var headers: [String: String]
    var body: Data
}

enum HTTPParse {
    enum Failure: Error, Equatable {
        case malformed
        case chunkedUnsupported
        case bodyTooLarge
    }

    enum Outcome {
        case incomplete
        case request(HTTPRequest)
        case failure(Failure)
    }

    static let maxHeaderBytes = 64 * 1024

    static func parse(_ data: Data, maxBodyBytes: Int) -> Outcome {
        guard let separator = data.range(of: Data("\r\n\r\n".utf8)) else {
            return data.count > maxHeaderBytes ? .failure(.malformed) : .incomplete
        }
        guard separator.lowerBound <= maxHeaderBytes else { return .failure(.malformed) }

        let head = String(decoding: data[..<separator.lowerBound], as: UTF8.self)
        var lines = head.components(separatedBy: "\r\n")
        guard !lines.isEmpty else { return .failure(.malformed) }

        let requestLine = lines.removeFirst().split(separator: " ")
        guard requestLine.count >= 3 else { return .failure(.malformed) }

        var headers: [String: String] = [:]
        for line in lines {
            guard let index = line.firstIndex(of: ":") else { continue }
            let name = line[..<index].trimmingCharacters(in: .whitespaces).lowercased()
            let value = line[line.index(after: index)...].trimmingCharacters(in: .whitespaces)
            if !name.isEmpty {
                headers[name] = value
            }
        }

        if headers["transfer-encoding"]?.lowercased().contains("chunked") == true {
            return .failure(.chunkedUnsupported)
        }

        let length: Int
        if let rawLength = headers["content-length"] {
            guard let parsed = Int(rawLength), parsed >= 0 else { return .failure(.malformed) }
            length = parsed
        } else {
            length = 0
        }
        guard length <= maxBodyBytes else { return .failure(.bodyTooLarge) }

        let bodyStart = separator.upperBound
        guard data.count >= bodyStart + length else { return .incomplete }
        let body = data.subdata(in: bodyStart..<(bodyStart + length))
        return .request(HTTPRequest(
            method: String(requestLine[0]),
            path: String(requestLine[1]),
            headers: headers,
            body: body
        ))
    }
}

enum ProxyError: Error, CustomStringConvertible {
    case keyMissing(String)
    case badPort
    case invalidUpstream(String)
    case upstream(String)

    var description: String {
        switch self {
        case .keyMissing(let name):
            return "当前供应商（\(name)）未配置 API Key，点「配置 API…」填写"
        case .badPort:
            return "端口无效"
        case .invalidUpstream(let value):
            return "供应商 Base URL 无效：\(value)"
        case .upstream(let text):
            return text
        }
    }
}

final class ProxyServer {
    struct Config {
        var port: UInt16 = 8787
        var upstreamBase: URL
        var userAgent: String
        var injectSessionHeader: Bool
        var timeout: TimeInterval = 600
        var apiKey: String = ""

        init(profile: ProviderProfile, credential: String, port: UInt16) throws {
            guard let base = URL(string: profile.upstreamBaseURL),
                  let scheme = base.scheme?.lowercased(),
                  ["http", "https"].contains(scheme),
                  base.host != nil else {
                throw ProxyError.invalidUpstream(profile.upstreamBaseURL)
            }
            self.port = port
            upstreamBase = base
            userAgent = profile.userAgent
            injectSessionHeader = profile.kind == .preset && profile.injectSessionHeader
            apiKey = credential
        }

        static func active(port: UInt16) throws -> Config {
            let profile: ProviderProfile
            switch ConfigStore.active() {
            case .success(let value): profile = value
            case .failure(let error): throw ProxyError.upstream(error.description)
            }

            if profile.kind == .preset, CredentialStore.key(for: profile.id) == nil {
                _ = CredentialStore.importLegacyIfNeeded()
            }
            let credential = CredentialStore.key(for: profile.id) ?? ""
            if profile.kind == .preset, credential.isEmpty {
                throw ProxyError.keyMissing(profile.name)
            }
            return try Config(profile: profile, credential: credential, port: port)
        }

        /// Test hook only: points the proxy at a mock upstream.
        static func fromEnvironment() -> Config {
            let env = ProcessInfo.processInfo.environment
            let port = UInt16(env["GOFORBUDDY_PORT"] ?? "") ?? 8787
            let scheme = env["GOFORBUDDY_UPSTREAM_SCHEME"] ?? "https"
            let host = env["GOFORBUDDY_UPSTREAM_HOST"] ?? "opencode.ai"
            let upstreamPort = Int(env["GOFORBUDDY_UPSTREAM_PORT"] ?? "") ?? (scheme == "https" ? 443 : 80)
            let base = env["GOFORBUDDY_UPSTREAM_BASE"] ?? "/inference/go/openai/v1"
            let defaultPort = scheme == "https" ? 443 : 80
            let portPart = upstreamPort == defaultPort ? "" : ":\(upstreamPort)"
            let fallback = URL(string: "\(scheme)://\(host)\(portPart)\(base)")!
            let apiKey = CredentialStore.key(for: ProviderProfile.opencodeGo.id) ?? loadAPIKey() ?? ""
            return Config(
                port: port,
                upstreamBase: fallback,
                userAgent: "opencode-go-bridge/1.0 (WorkBuddy)",
                injectSessionHeader: true,
                timeout: 600,
                apiKey: apiKey
            )
        }

        private init(port: UInt16, upstreamBase: URL, userAgent: String,
                     injectSessionHeader: Bool, timeout: TimeInterval, apiKey: String) {
            self.port = port
            self.upstreamBase = upstreamBase
            self.userAgent = userAgent
            self.injectSessionHeader = injectSessionHeader
            self.timeout = timeout
            self.apiKey = apiKey
        }
    }

    static let maxBodyBytes = 32 * 1024 * 1024

    private(set) var config: Config
    private var listener: NWListener?
    private let queue = DispatchQueue(label: "goforbuddy.proxy.server")
    private let stateLock = NSLock()
    private var running = false
    private var session: URLSession?
    private var activeRelays: [UUID: StreamRelay] = [:]
    private var activeTasks: [UUID: URLSessionDataTask] = [:]
    private var cancellationSignal: DispatchSemaphore?

    var onLog: ((String) -> Void)?

    var isRunning: Bool {
        stateLock.lock()
        defer { stateLock.unlock() }
        return running
    }

    init(config: Config) {
        self.config = config
    }

    static func loadAPIKey() -> String? {
        if let key = CredentialStore.key(for: ProviderProfile.opencodeGo.id),
           !key.isEmpty {
            return key
        }
        if let key = ProcessInfo.processInfo.environment["OPENCODE_GO_API_KEY"],
           !key.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return key.trimmingCharacters(in: .whitespacesAndNewlines)
        }
        let dotEnv = CredentialStore.parseDotEnv(
            path: ("~/.hermes/.env" as NSString).expandingTildeInPath
        )
        return dotEnv["OPENCODE_GO_API_KEY"].flatMap {
            let value = $0.trimmingCharacters(in: .whitespacesAndNewlines)
            return value.isEmpty ? nil : value
        }
    }

    func start() throws {
        guard let port = NWEndpoint.Port(rawValue: config.port) else { throw ProxyError.badPort }

        let configuration = URLSessionConfiguration.ephemeral
        configuration.timeoutIntervalForRequest = config.timeout
        configuration.timeoutIntervalForResource = config.timeout
        configuration.requestCachePolicy = .reloadIgnoringLocalCacheData
        session = URLSession(configuration: configuration)

        let parameters = NWParameters.tcp
        parameters.allowLocalEndpointReuse = true
        parameters.requiredLocalEndpoint = .hostPort(host: .ipv4(.loopback), port: port)
        let listener = try NWListener(using: parameters)
        let stopSignal = DispatchSemaphore(value: 0)
        cancellationSignal = stopSignal
        listener.stateUpdateHandler = { [weak self] state in
            guard let self = self else { return }
            switch state {
            case .ready:
                self.setRunning(true)
                self.onLog?("代理监听 127.0.0.1:\(self.config.port)")
            case .failed(let error):
                self.setRunning(false)
                self.onLog?("代理监听失败：\(error)")
                stopSignal.signal()
            case .cancelled:
                self.setRunning(false)
                stopSignal.signal()
            default:
                break
            }
        }
        listener.newConnectionHandler = { [weak self] connection in
            self?.accept(connection)
        }
        listener.start(queue: queue)
        self.listener = listener
    }

    func stop() {
        let listener = self.listener
        let signal = cancellationSignal
        listener?.cancel()
        if listener != nil {
            _ = signal?.wait(timeout: .now() + 2)
        }
        self.listener = nil
        cancellationSignal = nil
        session?.invalidateAndCancel()
        session = nil
        queue.async { [weak self] in
            guard let self = self else { return }
            for relay in self.activeRelays.values { relay.cancel() }
            for task in self.activeTasks.values { task.cancel() }
            self.activeRelays.removeAll()
            self.activeTasks.removeAll()
        }
        setRunning(false)
    }

    private func setRunning(_ value: Bool) {
        stateLock.lock()
        running = value
        stateLock.unlock()
    }

    // MARK: - Connection handling

    private func accept(_ connection: NWConnection) {
        let id = UUID()
        connection.stateUpdateHandler = { [weak self] state in
            switch state {
            case .failed, .cancelled:
                self?.cancelUpstream(id)
            default:
                break
            }
        }
        connection.start(queue: queue)
        read(id, connection: connection, buffer: Data())
    }

    private func read(_ id: UUID, connection: NWConnection, buffer: Data) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 256 * 1024) {
            [weak self] data, _, isComplete, error in
            guard let self = self else { return }
            var accumulated = buffer
            if let data = data { accumulated.append(data) }

            switch HTTPParse.parse(accumulated, maxBodyBytes: Self.maxBodyBytes) {
            case .request(let request):
                self.handle(id, request: request, connection: connection)
            case .failure(.chunkedUnsupported):
                self.sendError(connection, status: 411,
                               message: "Transfer-Encoding: chunked 不受支持，请发送 Content-Length")
            case .failure(.bodyTooLarge):
                self.sendError(connection, status: 413,
                               message: "请求体超过 \(Self.maxBodyBytes) 字节上限")
            case .failure(.malformed):
                self.sendError(connection, status: 400, message: "请求格式无效")
            case .incomplete:
                if accumulated.count > Self.maxBodyBytes + HTTPParse.maxHeaderBytes {
                    self.sendError(connection, status: 413,
                                   message: "请求体超过 \(Self.maxBodyBytes) 字节上限")
                } else if isComplete || error != nil {
                    self.sendError(connection, status: 400, message: "请求不完整")
                } else {
                    self.read(id, connection: connection, buffer: accumulated)
                }
            }
        }
    }

    static func isAllowed(method: String, path: String) -> Bool {
        let normalized = normalizedPath(path)
        guard !isUnsafePath(normalized) else { return false }
        if method == "GET" {
            return normalized == "/v1/models"
        }
        if method == "POST" {
            return normalized == "/v1/chat/completions"
        }
        return false
    }

    static func isUnsafePath(_ path: String) -> Bool {
        let lower = path.lowercased()
        if lower.contains("..") || lower.contains("//") || lower.contains("%2e") {
            return true
        }
        if let decoded = path.removingPercentEncoding {
            return decoded.contains("..") || decoded.contains("//")
        }
        return false
    }

    private static func normalizedPath(_ path: String) -> String {
        String(path.split(separator: "?", maxSplits: 1, omittingEmptySubsequences: false)[0])
    }

    private func handle(_ id: UUID, request: HTTPRequest, connection: NWConnection) {
        let path = Self.normalizedPath(request.path)
        if path == "/" || path == "/health" {
            let body = Data(#"{"ok":true,"bridge":"opencode-go"}"#.utf8)
            send(connection, status: 200, contentType: "application/json", body: body)
            return
        }
        guard Self.isAllowed(method: request.method, path: request.path) else {
            sendError(connection, status: 404, message: "unknown path: " + path)
            return
        }
        forward(id, request: request, path: path, connection: connection)
    }

    private func forward(_ id: UUID, request: HTTPRequest, path: String,
                         connection: NWConnection) {
        guard let session = session else {
            sendError(connection, status: 502, message: "upstream session not ready")
            return
        }
        let query = request.path.split(separator: "?", maxSplits: 1,
                                       omittingEmptySubsequences: false).dropFirst().first.map(String.init)
        guard Self.upstreamURL(forPath: path, query: query, config: config) != nil else {
            sendError(connection, status: 502, message: "upstream url invalid")
            return
        }
        guard let urlRequest = Self.makeUpstreamRequest(
            method: request.method,
            path: path,
            query: query,
            headers: request.headers,
            body: request.body,
            config: config
        ) else {
            sendError(connection, status: 502, message: "upstream request invalid")
            return
        }

        if Self.bodyMarksStream(request.body) {
            let relay = StreamRelay(connection: connection, timeout: config.timeout) {
                [weak self] text in
                self?.onLog?(text)
            }
            relay.onFinish = { [weak self] in
                self?.queue.async { self?.activeRelays.removeValue(forKey: id) }
            }
            activeRelays[id] = relay
            relay.start(urlRequest)
            return
        }

        let task = session.dataTask(with: urlRequest) { [weak self] data, response, error in
            guard let self = self else { return }
            self.queue.async {
                self.activeTasks.removeValue(forKey: id)
                if let error = error {
                    self.sendError(connection, status: 502,
                                   message: "upstream connect failed: \(error.localizedDescription)")
                    return
                }
                guard let http = response as? HTTPURLResponse else {
                    self.sendError(connection, status: 502,
                                   message: "upstream read failed: bad response")
                    return
                }
                let contentType = http.value(forHTTPHeaderField: "Content-Type") ?? "application/json"
                let payload = data ?? Data()
                if contentType.contains("event-stream") {
                    self.relayBufferedSSE(connection, payload: payload, status: http.statusCode,
                                          contentType: contentType)
                } else {
                    self.send(connection, status: http.statusCode, contentType: contentType, body: payload)
                }
            }
        }
        activeTasks[id] = task
        task.resume()
    }

    private func cancelUpstream(_ id: UUID) {
        queue.async { [weak self] in
            guard let self = self else { return }
            self.activeTasks.removeValue(forKey: id)?.cancel()
            self.activeRelays.removeValue(forKey: id)?.cancel()
        }
    }

    static func upstreamURL(forPath path: String, query: String?, config: Config) -> URL? {
        guard var components = URLComponents(url: config.upstreamBase, resolvingAgainstBaseURL: false) else {
            return nil
        }
        let suffix = path.hasPrefix("/v1") ? String(path.dropFirst(3)) : path
        let basePath = components.path.hasSuffix("/")
            ? String(components.path.dropLast()) : components.path
        components.path = basePath + suffix
        if let query = query, !query.isEmpty {
            components.percentEncodedQuery = query
        } else {
            components.percentEncodedQuery = nil
        }
        return components.url
    }

    static func makeUpstreamRequest(method: String,
                                    path: String,
                                    query: String? = nil,
                                    headers: [String: String],
                                    body: Data,
                                    config: Config) -> URLRequest? {
        guard let url = upstreamURL(forPath: path, query: query, config: config) else {
            return nil
        }
        var request = URLRequest(url: url)
        request.httpMethod = method
        request.timeoutInterval = config.timeout
        if !config.apiKey.isEmpty {
            request.setValue("Bearer \(config.apiKey)", forHTTPHeaderField: "Authorization")
        }
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.setValue(headers["accept"] ?? "application/json", forHTTPHeaderField: "Accept")
        request.setValue(config.userAgent, forHTTPHeaderField: "User-Agent")

        if method == "POST" {
            if config.injectSessionHeader {
                request.setValue(PyJSON.sessionID(forBody: body),
                                 forHTTPHeaderField: "x-opencode-session")
            }
            request.httpBody = body
        }
        return request
    }

    static func bodyMarksStream(_ body: Data) -> Bool {
        guard !body.isEmpty,
              let object = try? JSONSerialization.jsonObject(with: body) as? [String: Any] else {
            return false
        }
        return object["stream"] as? Bool == true
    }

    // MARK: - Responses

    private func sendError(_ connection: NWConnection, status: Int, message: String) {
        let payload: [String: Any] = [
            "error": ["message": SensitiveData.redact(message), "type": "bridge_error"],
        ]
        let body = Data(PyJSON.dump(payload).utf8)
        send(connection, status: status, contentType: "application/json", body: body)
    }

    private func send(_ connection: NWConnection, status: Int, contentType: String, body: Data) {
        var head = "HTTP/1.1 \(status) \(Self.reason(status))\r\n"
        head += "Content-Type: \(contentType)\r\n"
        head += "Content-Length: \(body.count)\r\n"
        head += "Connection: close\r\n\r\n"
        var payload = Data(head.utf8)
        payload.append(body)
        connection.send(content: payload, completion: .contentProcessed { _ in
            connection.cancel()
        })
    }

    private func relayBufferedSSE(_ connection: NWConnection, payload: Data,
                                  status: Int, contentType: String) {
        var head = "HTTP/1.1 \(status) \(Self.reason(status))\r\n"
        head += "Content-Type: \(contentType)\r\n"
        head += "Cache-Control: no-cache\r\n"
        head += "Connection: close\r\n"
        head += "Transfer-Encoding: chunked\r\n\r\n"
        connection.send(content: Data(head.utf8), completion: .contentProcessed { _ in })

        var frame = Data()
        if !payload.isEmpty {
            frame.append(Data(String(payload.count, radix: 16).utf8))
            frame.append(Data("\r\n".utf8))
            frame.append(payload)
            frame.append(Data("\r\n".utf8))
        }
        frame.append(Data("0\r\n\r\n".utf8))
        connection.send(content: frame, completion: .contentProcessed { _ in
            connection.cancel()
        })
    }

    private static func reason(_ status: Int) -> String {
        switch status {
        case 200: return "OK"
        case 400: return "Bad Request"
        case 401: return "Unauthorized"
        case 403: return "Forbidden"
        case 404: return "Not Found"
        case 411: return "Length Required"
        case 413: return "Payload Too Large"
        case 502: return "Bad Gateway"
        default: return "Status"
        }
    }
}

// MARK: - Streaming relay

final class StreamRelay: NSObject, URLSessionDataDelegate {
    private let connection: NWConnection
    private let timeout: TimeInterval
    private let log: (String) -> Void
    private let finishLock = NSLock()
    private var finished = false
    private var session: URLSession?
    private var task: URLSessionDataTask?
    private var headerSent = false

    var onFinish: (() -> Void)?

    init(connection: NWConnection, timeout: TimeInterval, log: @escaping (String) -> Void) {
        self.connection = connection
        self.timeout = timeout
        self.log = log
    }

    func start(_ request: URLRequest) {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.timeoutIntervalForRequest = timeout
        configuration.timeoutIntervalForResource = timeout
        let session = URLSession(configuration: configuration, delegate: self, delegateQueue: nil)
        self.session = session
        let task = session.dataTask(with: request)
        self.task = task
        task.resume()
    }

    func cancel() {
        task?.cancel()
    }

    func urlSession(_ session: URLSession,
                    dataTask: URLSessionDataTask,
                    didReceive response: URLResponse,
                    completionHandler: @escaping (URLSession.ResponseDisposition) -> Void) {
        let http = response as? HTTPURLResponse
        let status = http?.statusCode ?? 200
        let contentType = http?.value(forHTTPHeaderField: "Content-Type") ?? "text/event-stream"
        var head = "HTTP/1.1 \(status) \(StreamRelay.reason(status))\r\n"
        head += "Content-Type: \(contentType)\r\n"
        head += "Cache-Control: no-cache\r\n"
        head += "Connection: close\r\n"
        head += "Transfer-Encoding: chunked\r\n\r\n"
        connection.send(content: Data(head.utf8), completion: .contentProcessed { _ in })
        headerSent = true
        completionHandler(.allow)
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        guard headerSent, !data.isEmpty else { return }
        var frame = Data(String(data.count, radix: 16).utf8)
        frame.append(Data("\r\n".utf8))
        frame.append(data)
        frame.append(Data("\r\n".utf8))
        connection.send(content: frame, completion: .contentProcessed { _ in })
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        if let error = error, !headerSent {
            let payload: [String: Any] = [
                "error": [
                    "message": SensitiveData.redact(
                        "upstream connect failed: \(error.localizedDescription)"
                    ),
                    "type": "bridge_error",
                ],
            ]
            let body = Data(PyJSON.dump(payload).utf8)
            var frame = Data(
                "HTTP/1.1 502 Bad Gateway\r\nContent-Type: application/json\r\nContent-Length: \(body.count)\r\nConnection: close\r\n\r\n".utf8
            )
            frame.append(body)
            connection.send(content: frame, completion: .contentProcessed { [weak self] _ in
                self?.connection.cancel()
            })
        } else {
            connection.send(content: Data("0\r\n\r\n".utf8),
                            completion: .contentProcessed { [weak self] _ in
                self?.connection.cancel()
            })
        }
        session.invalidateAndCancel()
        finish()
    }

    private func finish() {
        finishLock.lock()
        let shouldFinish = !finished
        finished = true
        finishLock.unlock()
        if shouldFinish {
            onFinish?()
        }
    }

    private static func reason(_ status: Int) -> String {
        switch status {
        case 200: return "OK"
        case 400: return "Bad Request"
        case 401: return "Unauthorized"
        case 403: return "Forbidden"
        case 404: return "Not Found"
        case 502: return "Bad Gateway"
        default: return "Status"
        }
    }
}
