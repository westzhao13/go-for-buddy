#!/usr/bin/env python3
"""代理 L0/L1 对拍执行器：同一批请求打 Python 桥与 Swift 代理（都指向 mock 上游），
逐条比较「发出去的请求」和「回给客户端的内容」。"""
import base64
import json
import os
import signal
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
WORK = os.path.join(ROOT, "tests", "proxy-parity", ".build")
SWIFT = os.path.join(ROOT, "build", "GoForBuddy.app", "Contents", "MacOS", "GoForBuddy")

MOCK_PY_PORT = 8801
MOCK_SW_PORT = 8802
BRIDGE_PORT = 8790
SWIFT_PORT = 8791

CONTROLLED = ["authorization", "content-type", "accept", "user-agent", "x-opencode-session", "content-length"]


def wait_port(port, timeout=8.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.3):
                return True
        except OSError:
            time.sleep(0.1)
    raise RuntimeError(f"端口 {port} 没起来")


def start(cmd, env=None, log=None):
    handle = open(log, "ab") if log else subprocess.DEVNULL
    return subprocess.Popen(cmd, env={**os.environ, **(env or {})}, stdout=handle, stderr=handle)


def post(port, path, body: bytes, ctype="application/json"):
    request = urllib.request.Request(f"http://127.0.0.1:{port}{path}", data=body,
                                     headers={"Content-Type": ctype}, method="POST")
    return fetch(request)


def get(port, path):
    return fetch(urllib.request.Request(f"http://127.0.0.1:{port}{path}", method="GET"))


def fetch(request):
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return response.status, response.headers.get("Content-Type", ""), response.read()
    except urllib.error.HTTPError as error:
        return error.code, error.headers.get("Content-Type", ""), error.read()


def load_record(path):
    entries = []
    if not os.path.exists(path):
        return entries
    with open(path, encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if line:
                entries.append(json.loads(line))
    return entries


def headers_map(entry):
    out = {}
    for key, value in entry["headers"]:
        out.setdefault(key.lower(), value)
    return out


def body_of(entry):
    return base64.b64decode(entry["body_b64"])


def main():
    os.makedirs(WORK, exist_ok=True)
    rec_py = os.path.join(WORK, "rec_python.jsonl")
    rec_sw = os.path.join(WORK, "rec_swift.jsonl")
    procs = []

    try:
        procs.append(start([sys.executable, os.path.join(ROOT, "tests/proxy-parity/mock_upstream.py"),
                            "--port", str(MOCK_PY_PORT), "--record", rec_py,
                            "--delay", "0.05"], log=os.path.join(WORK, "mock_py.log")))
        procs.append(start([sys.executable, os.path.join(ROOT, "tests/proxy-parity/mock_upstream.py"),
                            "--port", str(MOCK_SW_PORT), "--record", rec_sw,
                            "--delay", "0.05"], log=os.path.join(WORK, "mock_sw.log")))
        procs.append(start([sys.executable, os.path.join(ROOT, "tests/proxy-parity/bridge_wrapper.py"),
                            "--port", str(BRIDGE_PORT), "--mock-port", str(MOCK_PY_PORT),
                            "--mock-base", "/mock"], log=os.path.join(WORK, "bridge.log")))
        swift_env = {
            "GOFORBUDDY_PORT": str(SWIFT_PORT),
            "GOFORBUDDY_UPSTREAM_SCHEME": "http",
            "GOFORBUDDY_UPSTREAM_HOST": "127.0.0.1",
            "GOFORBUDDY_UPSTREAM_PORT": str(MOCK_SW_PORT),
            "GOFORBUDDY_UPSTREAM_BASE": "/mock",
        }
        procs.append(start([SWIFT, "--serve"], env=swift_env, log=os.path.join(WORK, "swift.log")))

        for port in (MOCK_PY_PORT, MOCK_SW_PORT, BRIDGE_PORT, SWIFT_PORT):
            wait_port(port)

        cases = [
            ("R1 GET /v1/models", "GET", "/v1/models", None),
            ("R2 chat 非流式", "POST", "/v1/chat/completions",
             json.dumps({"model": "mock-model",
                         "messages": [{"role": "user", "content": "你好 🌏"}],
                         "max_tokens": 8}, ensure_ascii=False).encode()),
            ("R3 chat 流式", "POST", "/v1/chat/completions",
             json.dumps({"model": "mock-model",
                         "messages": [{"role": "user", "content": "ping"}],
                         "stream": True}).encode()),
            ("R4 流式无空格写法", "POST", "/v1/chat/completions",
             b'{"model":"mock-model","messages":[{"role":"user","content":"ping"}],"stream":true}'),
            ("R5 畸形 JSON", "POST", "/v1/chat/completions", b'{"messages": ['),
            ("R6 GET chat（应 404）", "GET", "/v1/chat/completions", None),
            ("R7 未知路径（应 404）", "POST", "/nope", b"{}"),
        ]

        responses = []
        for name, method, path, body in cases:
            if method == "GET":
                py = get(BRIDGE_PORT, path)
                sw = get(SWIFT_PORT, path)
            else:
                py = post(BRIDGE_PORT, path, body or b"")
                sw = post(SWIFT_PORT, path, body or b"")
            responses.append((name, py, sw))
            time.sleep(0.05)

        literal_stream_prompt = json.dumps({
            "model": "mock-model",
            "messages": [{"role": "user", "content": 'prompt contains "stream": true as text'}],
            "stream": False,
        }).encode()
        swift_literal = post(SWIFT_PORT, "/v1/chat/completions", literal_stream_prompt)
        time.sleep(0.4)
    finally:
        for proc in procs:
            try:
                proc.send_signal(signal.SIGTERM)
            except Exception:
                pass
        for proc in procs:
            try:
                proc.wait(timeout=3)
            except Exception:
                proc.kill()

    py_entries = load_record(rec_py)
    sw_entries = load_record(rec_sw)

    print(f"记录：python {len(py_entries)} 条 / swift {len(sw_entries)} 条")
    failures = []
    # The final Swift-only request pins top-level stream detection without
    # requiring the legacy Python bridge to reproduce the improved behavior.
    if len(sw_entries) != len(py_entries) + 1:
        failures.append(f"请求条数异常：python {len(py_entries)} / swift {len(sw_entries)}")

    for index, (py, sw) in enumerate(zip(py_entries, sw_entries)):
        label = f"#{index + 1} {py['method']} {py['path']}"
        if py["method"] != sw["method"] or py["path"] != sw["path"]:
            failures.append(f"{label}: method/path 不同 → {sw['method']} {sw['path']}")
        if body_of(py) != body_of(sw):
            failures.append(f"{label}: body 不同")
        hp, hs = headers_map(py), headers_map(sw)
        for header in CONTROLLED:
            if hp.get(header) != hs.get(header):
                failures.append(f"{label}: header {header} 不同 → {hp.get(header)!r} vs {hs.get(header)!r}")
        extra = sorted(set(hs) - set(hp))
        print(f"{label}: 受控头一致={all(hp.get(h) == hs.get(h) for h in CONTROLLED)}  仅 Swift 有的头={extra}")

    print("\n客户端响应对比：")
    for name, py, sw in responses:
        same_status = py[0] == sw[0]
        same_ctype = py[1].split(";")[0] == sw[1].split(";")[0]
        same_body = py[2] == sw[2]
        print(f"{name}: status {py[0]}/{sw[0]} {'✓' if same_status else '✗'} · "
              f"ctype {'✓' if same_ctype else '✗'} · body {'一致' if same_body else f'不同（{len(py[2])}B vs {len(sw[2])}B）'}")
        if not same_status:
            failures.append(f"{name}: 状态码 {py[0]} vs {sw[0]}")
        if not same_ctype:
            failures.append(f"{name}: Content-Type {py[1]!r} vs {sw[1]!r}")
        if not same_body and py[0] == 200 and sw[0] == 200:
            failures.append(f"{name}: 响应体不同")

    literal_ok = (
        swift_literal[0] == 200
        and swift_literal[1].split(";")[0] == "application/json"
        and not swift_literal[2].startswith(b"data:")
    )
    print(f"顶层 stream 判定（prompt 含字面量）: {'✓' if literal_ok else '✗'}")
    if not literal_ok:
        failures.append("prompt 中包含 \"stream\": true 时被误判为流式")

    print()
    if failures:
        print("❌ 未通过：")
        for item in failures:
            print("  -", item)
        sys.exit(1)
    print("✅ L0/L1 对拍通过（受控头 + body + 响应一致）")


if __name__ == "__main__":
    main()
