#!/usr/bin/env python3
"""Tests for the shared update contract fixture and local mock release server."""

from __future__ import annotations

import hashlib
import importlib.util
import json
import re
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.request
from contextlib import contextmanager
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
FIXTURE_PATH = REPO_ROOT / "tests" / "contracts" / "update_fixtures.json"
MOCK_RELEASE_PATH = Path(__file__).resolve().parent / "mock_release.py"
HEX64_RE = re.compile(r"^[0-9a-f]{64}$")
HEX64_ANYCASE_RE = re.compile(r"^[0-9a-fA-F]{64}$")


def load_mock_release_module():
    spec = importlib.util.spec_from_file_location("mock_release", MOCK_RELEASE_PATH)
    if spec is None or spec.loader is None:
        raise FileNotFoundError(f"Could not load {MOCK_RELEASE_PATH}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class _NoRedirectHandler(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def http_get(url: str) -> tuple[int, dict[str, str], bytes]:
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), _NoRedirectHandler())
    try:
        with opener.open(url, timeout=5) as resp:
            headers = {k.lower(): v for k, v in resp.headers.items()}
            return resp.status, headers, resp.read()
    except urllib.error.HTTPError as err:
        try:
            headers = {k.lower(): v for k, v in err.headers.items()}
            return err.code, headers, err.read()
        finally:
            err.close()


@contextmanager
def running_mock_server(assets_dir: Path, tag: str = "v9.9.9", **kwargs):
    mod = load_mock_release_module()
    server = mod.create_server(
        assets_dir=assets_dir,
        tag=tag,
        host="127.0.0.1",
        port=0,
        quiet=True,
        **kwargs,
    )
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        host, port = server.server_address
        yield f"http://{host}:{port}"
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)


class UpdateFixturesContractTests(unittest.TestCase):
    def test_update_fixtures_matches_shared_contract_schema(self) -> None:
        self.assertTrue(FIXTURE_PATH.is_file(), f"Missing contract fixture: {FIXTURE_PATH}")
        data = json.loads(FIXTURE_PATH.read_text(encoding="utf-8"))

        # Top-level contract keys
        expected_top_keys = {
            "versionCompare",
            "invalidVersions",
            "release",
            "expectedAssets",
            "checksums",
            "urls",
        }
        self.assertTrue(expected_top_keys.issubset(data.keys()))

        # versionCompare: covers < (-1), == (0), > (1), optional leading 'v', multi-digit numeric ordering
        version_compare = data["versionCompare"]
        self.assertGreaterEqual(len(version_compare), 3)
        orders = {entry["order"] for entry in version_compare}
        self.assertEqual(orders, {-1, 0, 1})
        self.assertIn({"a": "v0.4.2", "b": "0.4.10", "order": -1}, version_compare)
        self.assertIn({"a": "1.0.0", "b": "v1.0.0", "order": 0}, version_compare)
        self.assertIn({"a": "0.10.0", "b": "0.9.9", "order": 1}, version_compare)

        # invalidVersions: empty, missing patch, prerelease suffix, non-numeric, 4 segments
        invalid_versions = data["invalidVersions"]
        for bad in ("", "0.4", "v0.4.2-beta.1", "abc", "1.2.3.4"):
            self.assertIn(bad, invalid_versions)

        # release: standard v0.5.0 stable release with 3 assets (arm64 dmg, win portable zip, SHA256SUMS.txt)
        # Intentionally omits macOS x86_64 dmg so tests can verify "up-to-date ignores missing asset"
        # and "older version on missing arch reports MissingAsset".
        release = data["release"]
        self.assertEqual(release["tag_name"], "v0.5.0")
        self.assertIs(release["draft"], False)
        self.assertIs(release["prerelease"], False)
        self.assertIsInstance(release["body"], str)
        self.assertTrue(release["body"].strip())
        self.assertTrue(release["html_url"].startswith("https://github.com/"))

        assets = release["assets"]
        self.assertEqual(len(assets), 3)
        asset_names = [a["name"] for a in assets]
        self.assertEqual(
            asset_names,
            [
                "GoForBuddy-0.5.0-arm64.dmg",
                "GoForBuddy-0.5.0-windows-x64-portable.zip",
                "SHA256SUMS.txt",
            ],
        )
        for asset in assets:
            self.assertTrue(asset["browser_download_url"].startswith("https://github.com/"))
            self.assertIsInstance(asset["size"], int)
            self.assertGreater(asset["size"], 0)

        # expectedAssets: all three platform targets
        self.assertEqual(
            data["expectedAssets"],
            {
                "macos-arm64": "GoForBuddy-0.5.0-arm64.dmg",
                "macos-x86_64": "GoForBuddy-0.5.0-x86_64.dmg",
                "windows-x64": "GoForBuddy-0.5.0-windows-x64-portable.zip",
            },
        )

        # checksums: two entries, includes '*' binary marker, blank line, uppercase/mixed hex,
        # and expected lowercase hex map without leading '*'
        checksums = data["checksums"]
        text = checksums["text"]
        expected = checksums["expected"]
        self.assertIn("\n\n", text, "checksums.text must include a blank line")
        self.assertIn("*", text, "checksums.text must include a '*' binary mode marker")
        self.assertTrue(
            any("A" <= ch <= "F" for ch in text),
            "checksums.text must include uppercase hex digits",
        )
        self.assertTrue(
            any("a" <= ch <= "f" for ch in text.split()[0] + text.split()[2]),
            "checksums.text should exercise mixed-case hex normalization",
        )
        self.assertEqual(
            set(expected.keys()),
            {
                "GoForBuddy-0.5.0-arm64.dmg",
                "GoForBuddy-0.5.0-windows-x64-portable.zip",
            },
        )
        parsed = {}
        for line in text.splitlines():
            stripped = line.strip()
            if not stripped:
                continue
            parts = stripped.split()
            self.assertEqual(len(parts), 2)
            digest, filename = parts
            self.assertRegex(digest, HEX64_ANYCASE_RE)
            parsed[filename.lstrip("*")] = digest.lower()
        self.assertEqual(parsed, expected)
        for digest in expected.values():
            self.assertRegex(digest, HEX64_RE)

        # urls: prod vs override allow/reject policies
        urls = data["urls"]
        self.assertEqual(
            set(urls.keys()),
            {"prodAllowed", "prodRejected", "overrideAllowed", "overrideRejected"},
        )
        for key in ("prodAllowed", "prodRejected", "overrideAllowed", "overrideRejected"):
            self.assertGreaterEqual(len(urls[key]), 4, f"{key} should contain multiple cases")

        for required in (
            "https://github.com/a",
            "https://api.github.com/a",
            "https://objects.githubusercontent.com/a",
            "https://release-assets.githubusercontent.com/a",
        ):
            self.assertIn(required, urls["prodAllowed"])

        for required in (
            "http://github.com/a",
            "http://127.0.0.1:9000/a",
            "http://localhost/a",
            "https://evil.example.com/a",
            "https://notgithub.com/a",
            "https://evilgithubusercontent.com/a",
            "ftp://github.com/a",
            "file:///etc/passwd",
            "not a url",
        ):
            self.assertIn(required, urls["prodRejected"])

        for required in (
            "https://github.com/a",
            "https://mirror.example.com/a",
            "http://127.0.0.1:9000/a",
            "http://localhost/a",
        ):
            self.assertIn(required, urls["overrideAllowed"])

        for required in (
            "http://github.com/a",
            "http://example.com/a",
            "ftp://127.0.0.1/a",
            "file:///etc/passwd",
        ):
            self.assertIn(required, urls["overrideRejected"])


class MockReleaseServerTests(unittest.TestCase):
    def _create_sample_assets(self, directory: Path) -> dict[str, bytes]:
        assets = {
            "GoForBuddy-9.9.9-arm64.dmg": b"fake-macos-dmg-payload-v9.9.9",
            "GoForBuddy-9.9.9-windows-x64-portable.zip": b"PK\x03\x04fake-win-zip-v9.9.9",
        }
        for name, content in assets.items():
            (directory / name).write_bytes(content)
        # Hidden file and pre-existing stale SHA256SUMS.txt should not pollute generated release
        (directory / ".DS_Store").write_bytes(b"macos-finder-metadata")
        (directory / "SHA256SUMS.txt").write_text("stale\n", encoding="utf-8")
        return assets

    def test_serves_latest_release_assets_and_matching_checksums(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            assets_dir = Path(tmp)
            expected_files = self._create_sample_assets(assets_dir)

            with running_mock_server(assets_dir, tag="v9.9.9") as base_url:
                status, headers, body = http_get(f"{base_url}/releases/latest")
                self.assertEqual(status, 200)
                self.assertIn("application/json", headers.get("content-type", ""))

                release = json.loads(body.decode("utf-8"))
                self.assertEqual(release["tag_name"], "v9.9.9")
                self.assertIs(release["draft"], False)
                self.assertIs(release["prerelease"], False)
                self.assertIsInstance(release["body"], str)
                self.assertTrue(release["body"].strip())
                self.assertTrue(release["html_url"].startswith(base_url))

                assets_by_name = {a["name"]: a for a in release["assets"]}
                self.assertEqual(
                    set(assets_by_name.keys()),
                    set(expected_files.keys()) | {"SHA256SUMS.txt"},
                )

                # Download each binary asset and verify exact bytes + advertised size
                downloaded_hashes: dict[str, str] = {}
                for name, expected_bytes in expected_files.items():
                    meta = assets_by_name[name]
                    self.assertEqual(meta["size"], len(expected_bytes))
                    self.assertTrue(meta["browser_download_url"].startswith(base_url))

                    a_status, _, a_bytes = http_get(meta["browser_download_url"])
                    self.assertEqual(a_status, 200)
                    self.assertEqual(a_bytes, expected_bytes)
                    downloaded_hashes[name] = hashlib.sha256(a_bytes).hexdigest()

                # Download SHA256SUMS.txt and verify digests match actual downloaded bytes
                sums_meta = assets_by_name["SHA256SUMS.txt"]
                s_status, _, s_bytes = http_get(sums_meta["browser_download_url"])
                self.assertEqual(s_status, 200)
                self.assertEqual(len(s_bytes), sums_meta["size"])

                parsed_sums: dict[str, str] = {}
                for line in s_bytes.decode("utf-8").splitlines():
                    if not line.strip():
                        continue
                    digest, fname = line.split(None, 1)
                    self.assertRegex(digest, HEX64_RE)
                    parsed_sums[fname.lstrip("*")] = digest

                self.assertEqual(parsed_sums, downloaded_hashes)

                # Unknown paths and hidden/traversal attempts must return 404
                for missing_path in ("/unknown", "/assets/nonexistent.dmg", "/assets/.DS_Store", "/assets/../etc/passwd"):
                    m_status, _, _ = http_get(f"{base_url}{missing_path}")
                    self.assertEqual(m_status, 404, f"Expected 404 for {missing_path}")

    def test_bad_checksum_returns_mismatched_hex_digests(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            assets_dir = Path(tmp)
            expected_files = self._create_sample_assets(assets_dir)

            with running_mock_server(assets_dir, tag="v9.9.9", bad_checksum=True) as base_url:
                status, _, body = http_get(f"{base_url}/releases/latest")
                self.assertEqual(status, 200)
                release = json.loads(body.decode("utf-8"))
                assets_by_name = {a["name"]: a for a in release["assets"]}

                sums_meta = assets_by_name["SHA256SUMS.txt"]
                s_status, _, s_bytes = http_get(sums_meta["browser_download_url"])
                self.assertEqual(s_status, 200)
                self.assertEqual(len(s_bytes), sums_meta["size"])

                parsed_sums: dict[str, str] = {}
                for line in s_bytes.decode("utf-8").splitlines():
                    if not line.strip():
                        continue
                    digest, fname = line.split(None, 1)
                    self.assertRegex(digest, HEX64_RE)
                    parsed_sums[fname.lstrip("*")] = digest

                self.assertEqual(set(parsed_sums.keys()), set(expected_files.keys()))
                for name in expected_files:
                    a_status, _, a_bytes = http_get(assets_by_name[name]["browser_download_url"])
                    self.assertEqual(a_status, 200)
                    actual_digest = hashlib.sha256(a_bytes).hexdigest()
                    self.assertNotEqual(parsed_sums[name], actual_digest)

    def test_redirect_http_redirects_asset_downloads_and_redirect_endpoint(self) -> None:
        downgrade_target = "http://example.com/downgraded.dmg"
        with tempfile.TemporaryDirectory() as tmp:
            assets_dir = Path(tmp)
            expected_files = self._create_sample_assets(assets_dir)

            with running_mock_server(
                assets_dir,
                tag="v9.9.9",
                redirect_http=downgrade_target,
            ) as base_url:
                status, _, body = http_get(f"{base_url}/releases/latest")
                self.assertEqual(status, 200)
                release = json.loads(body.decode("utf-8"))
                assets_by_name = {a["name"]: a for a in release["assets"]}

                # SHA256SUMS.txt remains reachable so full download flow reaches the asset redirect
                s_status, _, _ = http_get(assets_by_name["SHA256SUMS.txt"]["browser_download_url"])
                self.assertEqual(s_status, 200)

                # Binary asset downloads redirect to the configured HTTP downgrade URL
                for name in expected_files:
                    r_status, r_headers, _ = http_get(assets_by_name[name]["browser_download_url"])
                    self.assertEqual(r_status, 302)
                    self.assertEqual(r_headers.get("location"), downgrade_target)

                # Dedicated /releases/redirect endpoint also returns 302 for CLI --check-update testing
                c_status, c_headers, _ = http_get(f"{base_url}/releases/redirect")
                self.assertEqual(c_status, 302)
                self.assertEqual(c_headers.get("location"), downgrade_target)

                # Missing assets still return 404 rather than redirecting
                m_status, _, _ = http_get(f"{base_url}/assets/missing.dmg")
                self.assertEqual(m_status, 404)

    def test_cli_flags_start_server_with_bad_checksum_and_redirect(self) -> None:
        downgrade_target = "http://example.com/evil.zip"
        with tempfile.TemporaryDirectory() as tmp:
            assets_dir = Path(tmp)
            expected_files = self._create_sample_assets(assets_dir)

            proc = subprocess.Popen(
                [
                    sys.executable,
                    str(MOCK_RELEASE_PATH),
                    "--dir",
                    str(assets_dir),
                    "--tag",
                    "v9.9.9",
                    "--port",
                    "0",
                    "--bad-checksum",
                    "--redirect-http",
                    downgrade_target,
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            try:
                assert proc.stdout is not None
                first_line = proc.stdout.readline().strip()
                prefix = "Mock release server listening on "
                self.assertTrue(
                    first_line.startswith(prefix),
                    f"Unexpected startup line: {first_line!r}",
                )
                base_url = first_line[len(prefix) :]
                self.assertTrue(base_url.startswith("http://127.0.0.1:"))

                status, _, body = http_get(f"{base_url}/releases/latest")
                self.assertEqual(status, 200)
                release = json.loads(body.decode("utf-8"))
                self.assertEqual(release["tag_name"], "v9.9.9")
                assets_by_name = {a["name"]: a for a in release["assets"]}

                # Checksum is corrupted by --bad-checksum
                s_status, _, s_bytes = http_get(assets_by_name["SHA256SUMS.txt"]["browser_download_url"])
                self.assertEqual(s_status, 200)
                parsed_sums = {
                    line.split(None, 1)[1].lstrip("*"): line.split(None, 1)[0]
                    for line in s_bytes.decode("utf-8").splitlines()
                    if line.strip()
                }
                for name, raw in expected_files.items():
                    self.assertNotEqual(parsed_sums[name], hashlib.sha256(raw).hexdigest())

                # Asset download redirects via --redirect-http
                r_status, r_headers, _ = http_get(
                    assets_by_name["GoForBuddy-9.9.9-arm64.dmg"]["browser_download_url"]
                )
                self.assertEqual(r_status, 302)
                self.assertEqual(r_headers.get("location"), downgrade_target)
            finally:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)
                if proc.stdout is not None:
                    proc.stdout.close()
                if proc.stderr is not None:
                    proc.stderr.close()


if __name__ == "__main__":
    unittest.main()
