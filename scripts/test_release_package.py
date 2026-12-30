"""Regression tests for release archive identity and fail-closed asset collection."""
import json
import tempfile
import unittest
import zipfile
from pathlib import Path

import release_package as package


class ReleasePackageTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.directory = Path(self.temporary.name)

    def fixture(self, platform, *, bad_hash=False, executable=True):
        binary = "rx-lsp.exe" if platform.startswith("windows") else "rx-lsp"
        contents = platform.encode()
        manifest = {"version": package.version(), "platform": platform,
                    "target": package.PLATFORMS[platform], "binary": binary,
                    "bytes": len(contents), "sha256": "bad" if bad_hash else package.sha(contents)}
        archive = self.directory / package.filename(platform)
        with zipfile.ZipFile(archive, "x") as z:
            package.put(z, binary, contents, executable=executable)
            package.put(z, "LICENSE", (package.ROOT / "LICENSE").read_bytes())
            package.put(z, "README.md", b"fixture")
            package.put(z, "editors/rx-lsp.json", b"{}")
            package.put(z, "licenses/rust/COPYRIGHT-library.html", b"fixture")
            package.put(z, "manifest.json", json.dumps(manifest).encode())
        return archive

    def all_fixtures(self):
        for platform in package.PLATFORMS:
            self.fixture(platform)

    def test_collect_then_verify(self):
        self.all_fixtures()
        package.collect(self.directory, True)
        package.collect(self.directory, False)
        self.assertEqual(5, len((self.directory / "SHA256SUMS").read_text().splitlines()))

    def test_missing_platform_refused(self):
        self.fixture("windows-x86_64")
        with self.assertRaises(ValueError):
            package.collect(self.directory, True)

    def test_unexpected_asset_refused(self):
        self.all_fixtures()
        (self.directory / "extra.zip").touch()
        with self.assertRaises(ValueError):
            package.collect(self.directory, True)

    def test_checksum_tamper_refused(self):
        self.all_fixtures()
        package.collect(self.directory, True)
        with (self.directory / "SHA256SUMS").open("ab") as f:
            f.write(b"bad")
        with self.assertRaises(ValueError):
            package.collect(self.directory, False)

    def test_wrong_binary_hash_refused(self):
        archive = self.fixture("linux-x86_64", bad_hash=True)
        with self.assertRaises(ValueError):
            package.verify_one("linux-x86_64", archive)

    def test_nonexecutable_refused(self):
        archive = self.fixture("macos-aarch64", executable=False)
        with self.assertRaises(ValueError):
            package.verify_one("macos-aarch64", archive)

    def test_wrong_platform_refused(self):
        archive = self.fixture("linux-x86_64")
        with self.assertRaises(ValueError):
            package.verify_one("linux-aarch64", archive)


if __name__ == "__main__":
    unittest.main()