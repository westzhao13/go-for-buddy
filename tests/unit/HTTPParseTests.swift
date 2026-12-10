import Foundation

enum HTTPParseTests {
    static func run() {
        testContentLength()
        testRepeatedHeaderUsesLastValue()
        testChunkedIsRejected()
        testBodyLimit()
    }

    private static func parse(_ text: String) -> HTTPParse.Outcome {
        HTTPParse.parse(Data(text.utf8), maxBodyBytes: 32 * 1024 * 1024)
    }

    private static func testContentLength() {
        switch parse("POST /v1/chat/completions HTTP/1.1\r\nContent-Length: 4\r\n\r\nping") {
        case .request(let request):
            Assert.eq(request.method, "POST", "HTTP method")
            Assert.eq(request.path, "/v1/chat/completions", "HTTP path")
            Assert.eq(String(decoding: request.body, as: UTF8.self), "ping", "HTTP body")
        default:
            Assert.failures.append("Content-Length 请求未解析")
        }
    }

    private static func testRepeatedHeaderUsesLastValue() {
        switch parse("GET /v1/models HTTP/1.1\r\nX-Test: one\r\nX-Test: two\r\n\r\n") {
        case .request(let request):
            Assert.eq(request.headers["x-test"], "two", "重复头取后者")
        default:
            Assert.failures.append("重复头请求未解析")
        }
    }

    private static func testChunkedIsRejected() {
        switch parse("POST /v1/chat/completions HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n") {
        case .failure(.chunkedUnsupported):
            break
        default:
            Assert.failures.append("chunked 请求应明确拒绝")
        }
    }

    private static func testBodyLimit() {
        let outcome = HTTPParse.parse(
            Data("POST /v1/chat/completions HTTP/1.1\r\nContent-Length: 33\r\n\r\n".utf8),
            maxBodyBytes: 32
        )
        switch outcome {
        case .failure(.bodyTooLarge):
            break
        default:
            Assert.failures.append("超限请求应返回 bodyTooLarge")
        }
    }
}
