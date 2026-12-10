#!/usr/bin/env python3
"""基准实现：完全照抄 bridge.py 的 session 派生逻辑（54-63 行），用于对拍。

输出格式：<fixture id>\t<session id>\t<seed 的 repr（调试用）>
"""
import base64
import hashlib
import json
import sys


def session_id_from_body(data: dict) -> str:
    msgs = data.get("messages") or []
    seed = json.dumps(msgs[:2], ensure_ascii=False, sort_keys=True) + str(data.get("model"))
    return "ses_" + hashlib.sha256(seed.encode()).hexdigest()[:24]


def seed_of(data: dict) -> str:
    msgs = data.get("messages") or []
    seed = json.dumps(msgs[:2], ensure_ascii=False, sort_keys=True) + str(data.get("model"))
    return base64.b64encode(seed.encode()).decode()


def main() -> None:
    fixtures = json.load(open(sys.argv[1], encoding="utf-8"))
    for item in fixtures:
        payload = item["payload"]
        print(f"{item['id']}\t{session_id_from_body(payload)}\t{seed_of(payload)}")


if __name__ == "__main__":
    main()
