import Foundation

enum StreamDetectTests {
    static func run() {
        Assert.isTrue(ProxyServer.bodyMarksStream(Data(#"{"model":"m","stream":true}"#.utf8)), "标准 stream=true")
        Assert.isTrue(ProxyServer.bodyMarksStream(Data(#"{"model":"m","stream" : true}"#.utf8)), "空格 stream=true")
        Assert.isFalse(
            ProxyServer.bodyMarksStream(Data(#"{"messages":[{"content":"\"stream\": true"}],"stream":false}"#.utf8)),
            "prompt 内字样不误判"
        )
        Assert.isFalse(
            ProxyServer.bodyMarksStream(Data(#"{"metadata":{"stream":true},"stream":false}"#.utf8)),
            "嵌套 stream 不误判"
        )
    }
}
