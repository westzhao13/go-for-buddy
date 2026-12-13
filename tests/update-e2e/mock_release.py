#!/usr/bin/env python3
"""Local mock GitHub Releases server for Go for Buddy update E2E testing.

Standard library only. Serves a GitHub-shaped `/releases/latest` endpoint,
asset files from `--dir`, and a dynamically computed `SHA256SUMS.txt`.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import quote, unquote, urlsplit

CHECKSUMS_NAME = "SHA256SUMS.txt"
STREAM_CHUNK_BYTES = 64 * 1024


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(STREAM_CHUNK_BYTES)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest()


class MockReleaseServer(ThreadingHTTPServer):
    allow_reuse_address = True

    def __init__(
        self,
        server_address: tuple[str, int],
        *,
        assets_dir: Path,
        tag: str,
        notes: str | None = None,
        bad_checksum: bool = False,
        redirect_http: str | None = None,
        quiet: bool = False,
    ) -> None:
        self.assets_dir = assets_dir.resolve()
        if not self.assets_dir.is_dir():
            raise ValueError(f"Assets directory does not exist: {self.assets_dir}")
        self.tag = tag
        self.notes = notes if notes is not None else f"Mock release {tag} for local update E2E testing."
        self.bad_checksum = bad_checksum
        self.redirect_http = redirect_http
        self.quiet = quiet
        super().__init__(server_address, MockReleaseHandler)

    def base_url(self) -> str:
        host, port = self.server_address[:2]
        return f"http://{host}:{port}"

    def list_asset_files(self) -> list[Path]:
        files = [
            entry
            for entry in self.assets_dir.iterdir()
            if entry.is_file() and not entry.name.startswith(".") and entry.name != CHECKSUMS_NAME
        ]
        files.sort(key=lambda p: p.name)
        return files

    def build_checksums_bytes(self, files: list[Path]) -> bytes:
        lines: list[str] = []
        for path in files:
            digest = sha256_file(path)
            if self.bad_checksum:
                digest = "f" * 64 if digest == "0" * 64 else "0" * 64
            lines.append(f"{digest}  {path.name}\n")
        return "".join(lines).encode("utf-8")

    def build_release_payload(self) -> dict[str, object]:
        base = self.base_url()
        files = self.list_asset_files()
        checksums_bytes = self.build_checksums_bytes(files)

        assets = [
            {
                "name": path.name,
                "browser_download_url": f"{base}/assets/{quote(path.name)}",
                "size": path.stat().st_size,
            }
            for path in files
        ]
        assets.append(
            {
                "name": CHECKSUMS_NAME,
                "browser_download_url": f"{base}/assets/{CHECKSUMS_NAME}",
                "size": len(checksums_bytes),
            }
        )
        return {
            "tag_name": self.tag,
            "name": self.tag,
            "draft": False,
            "prerelease": False,
            "body": self.notes,
            "html_url": f"{base}/releases/tag/{quote(self.tag)}",
            "assets": assets,
        }


class MockReleaseHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server: MockReleaseServer  # type: ignore[assignment]

    def log_message(self, format: str, *args: object) -> None:
        if not self.server.quiet:
            super().log_message(format, *args)

    def _send_bytes(self, status: int, content_type: str, payload: bytes) -> None:
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def _send_json(self, status: int, payload: dict[str, object]) -> None:
        data = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        self._send_bytes(status, "application/json; charset=utf-8", data)

    def _send_redirect(self, location: str) -> None:
        self.send_response(302)
        self.send_header("Location", location)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def _send_file(self, path: Path) -> None:
        size = path.stat().st_size
        self.send_response(200)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Length", str(size))
        self.end_headers()
        with path.open("rb") as fh:
            while True:
                chunk = fh.read(STREAM_CHUNK_BYTES)
                if not chunk:
                    break
                self.wfile.write(chunk)

    def do_GET(self) -> None:
        path = urlsplit(self.path).path

        if path == "/releases/latest":
            self._send_json(200, self.server.build_release_payload())
            return

        if path == "/releases/redirect":
            if self.server.redirect_http:
                self._send_redirect(self.server.redirect_http)
            else:
                self._send_json(404, {"message": "Not Found"})
            return

        if path.startswith("/assets/"):
            raw_name = path[len("/assets/") :]
            if "/" in raw_name:
                self._send_json(404, {"message": "Not Found"})
                return
            filename = unquote(raw_name)
            if "/" in filename or "\\" in filename or filename in ("", ".", ".."):
                self._send_json(404, {"message": "Not Found"})
                return

            files = self.server.list_asset_files()
            if filename == CHECKSUMS_NAME:
                payload = self.server.build_checksums_bytes(files)
                self._send_bytes(200, "text/plain; charset=utf-8", payload)
                return

            by_name = {f.name: f for f in files}
            target = by_name.get(filename)
            if target is None:
                self._send_json(404, {"message": "Not Found"})
                return
            if self.server.redirect_http:
                self._send_redirect(self.server.redirect_http)
                return
            self._send_file(target)
            return

        self._send_json(404, {"message": "Not Found"})


def create_server(
    assets_dir: Path | str,
    tag: str,
    *,
    host: str = "127.0.0.1",
    port: int = 9911,
    notes: str | None = None,
    bad_checksum: bool = False,
    redirect_http: str | None = None,
    quiet: bool = False,
) -> MockReleaseServer:
    return MockReleaseServer(
        (host, port),
        assets_dir=Path(assets_dir),
        tag=tag,
        notes=notes,
        bad_checksum=bad_checksum,
        redirect_http=redirect_http,
        quiet=quiet,
    )


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Local mock GitHub Releases server for Go for Buddy update E2E testing."
    )
    parser.add_argument("--dir", required=True, help="Directory containing release asset files")
    parser.add_argument("--tag", required=True, help="Release tag name (e.g. v9.9.9)")
    parser.add_argument("--port", type=int, default=9911, help="TCP port on 127.0.0.1 (default: 9911)")
    parser.add_argument("--notes", default=None, help="Optional release notes body text")
    parser.add_argument(
        "--bad-checksum",
        action="store_true",
        help="Intentionally return mismatched SHA-256 digests in SHA256SUMS.txt",
    )
    parser.add_argument(
        "--redirect-http",
        default=None,
        metavar="URL",
        help="Return 302 redirect to URL for asset downloads (and /releases/redirect) to test HTTP downgrade blocking",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    try:
        server = create_server(
            assets_dir=args.dir,
            tag=args.tag,
            host="127.0.0.1",
            port=args.port,
            notes=args.notes,
            bad_checksum=args.bad_checksum,
            redirect_http=args.redirect_http,
        )
    except ValueError as err:
        print(f"error: {err}", file=sys.stderr)
        return 2

    base = server.base_url()
    print(f"Mock release server listening on {base}", flush=True)
    print(f"  GOFORBUDDY_UPDATE_API={base}/releases/latest", flush=True)
    if args.bad_checksum:
        print("  mode: --bad-checksum (SHA256SUMS.txt digests intentionally mismatched)", flush=True)
    if args.redirect_http:
        print(f"  mode: --redirect-http -> {args.redirect_http}", flush=True)
        print(f"  redirect check API: GOFORBUDDY_UPDATE_API={base}/releases/redirect", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
