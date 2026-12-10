#!/usr/bin/env python3
"""把 bridge.py 指向 mock 上游（不改 bridge.py 一行），用于 L0 请求侧对拍。

做法：导入 bridge 模块前，把 http.client.HTTPSConnection 替换成指向 mock 的
HTTPConnection，并覆盖模块级 UPSTREAM_BASE；随后用 bridge 自己的 Handler 起服务。
"""
import argparse
import http.client
import importlib.util
import os

BRIDGE_PATH = os.path.expanduser("~/.local/share/opencode-go-bridge/bridge.py")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=8790)
    parser.add_argument("--mock-port", type=int, default=8799)
    parser.add_argument("--mock-base", default="/mock")
    args = parser.parse_args()

    mock_host, mock_port = "127.0.0.1", args.mock_port

    class MirroredHTTPS(http.client.HTTPConnection):
        def __init__(self, host, port=443, timeout=None, **kwargs):
            super().__init__(mock_host, mock_port, timeout=timeout)

    http.client.HTTPSConnection = MirroredHTTPS

    spec = importlib.util.spec_from_file_location("bridge_under_test", BRIDGE_PATH)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)

    module.UPSTREAM_BASE = args.mock_base
    module.UPSTREAM_HOST = mock_host

    server = module.ThreadingHTTPServer((module.BIND, args.port), module.Handler)
    print(f"bridge(mock) on 127.0.0.1:{args.port} -> mock :{mock_port}{args.mock_base}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
