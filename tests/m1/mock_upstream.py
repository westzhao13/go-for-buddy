#!/usr/bin/env python3
"""Mock 上游：记录收到的每个请求，按路径回放固定响应（对拍用，不联网）。"""
import argparse
import base64
import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

RECORD_LOCK = threading.Lock()

FIXED_MODELS = {
    "object": "list",
    "data": [
        {"id": "mock-model", "object": "model", "created": 1700000000, "name": "Mock Model",
         "type": "chat", "limit": {"context": 1000}, "modalities": {"input": ["text"]},
         "capabilities": {"tools": {"supported": True}}, "recommended_api": "chat-completions"}
    ],
}

FIXED_CHAT = {
    "id": "mock-chat-1",
    "object": "chat.completion",
    "created": 1700000000,
    "model": "mock-model",
    "choices": [{"index": 0, "message": {"role": "assistant", "content": "pong"}, "finish_reason": "stop"}],
    "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
}

SSE_CHUNKS = [
    'data: {"id":"mock-chunk-1","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"content":"po"}}]}\n\n',
    'data: {"id":"mock-chunk-2","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"content":"ng"}}]}\n\n',
    'data: [DONE]\n\n',
]


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    record_path = None
    delay = 0.15

    def log_message(self, fmt, *args):
        pass

    def _record(self, body: bytes):
        entry = {
            "method": self.command,
            "path": self.path,
            "headers": [[k, v] for k, v in self.headers.items()],
            "body_b64": base64.b64encode(body).decode(),
            "ts": time.time(),
        }
        with RECORD_LOCK:
            with open(self.record_path, "a", encoding="utf-8") as fh:
                fh.write(json.dumps(entry, ensure_ascii=False) + "\n")

    def _body(self) -> bytes:
        length = int(self.headers.get("Content-Length") or 0)
        return self.rfile.read(length) if length else b""

    def _send_json(self, status: int, payload: dict):
        data = json.dumps(payload).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self._record(b"")
        path = self.path.split("?")[0]
        if path.endswith("/models"):
            self._send_json(200, FIXED_MODELS)
        elif path.endswith("/unauth"):
            self._send_json(401, {"error": {"message": "unauthorized", "type": "invalid_request_error"}})
        else:
            self._send_json(404, {"error": {"message": "mock unknown path", "type": "mock"}})

    def do_POST(self):
        body = self._body()
        self._record(body)
        path = self.path.split("?")[0]
        if not path.endswith("/chat/completions"):
            self._send_json(404, {"error": {"message": "mock unknown path", "type": "mock"}})
            return
        try:
            streaming = json.loads(body or b"{}").get("stream") is True
        except (json.JSONDecodeError, AttributeError):
            streaming = False
        if not streaming:
            self._send_json(200, FIXED_CHAT)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        for chunk in SSE_CHUNKS:
            payload = chunk.encode()
            self.wfile.write(b"%x\r\n" % len(payload) + payload + b"\r\n")
            self.wfile.flush()
            time.sleep(self.delay)
        self.wfile.write(b"0\r\n\r\n")
        self.wfile.flush()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--record", required=True)
    parser.add_argument("--delay", type=float, default=0.15)
    args = parser.parse_args()

    Handler.record_path = args.record
    Handler.delay = args.delay
    open(args.record, "w").close()

    server = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    print(f"mock upstream on 127.0.0.1:{args.port} -> {args.record}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
