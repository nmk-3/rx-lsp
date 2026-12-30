"""Regression tests for release archive identity and fail-closed asset collection."""
import json
import subprocess
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

import release_package as package


class ReleasePackageTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.directory = Path(self.temporary.name)

    def fixture(self, platform, *, bad_hash=False, executable=True, overrides=None):
        binary = "rx-lsp.exe" if platform.startswith("windows") else "rx-lsp"
        contents = platform.encode()
        manifest = {"version": package.version(), "platform": platform,
                    "target": package.PLATFORMS[platform], "binary": binary,
                    "bytes": len(contents), "sha256": "bad" if bad_hash else package.sha(contents)}
        archive = self.directory / package.filename(platform)
        with zipfile.ZipFile(archive, "x") as z:
            package.put(z, binary, contents, executable=executable)
            for path in package.REPO_FILES:
                data = overrides[path] if overrides and path in overrides else package.repo_bytes(path)
                package.put(z, path, data)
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

    def test_cross_checkout_line_endings(self):
        # Two worktrees of the same commit can have different checkout bytes.
        # Use a local clone only; never modify the real checkout or Git refs.
        repo = package.ROOT
        clone = self.directory / "crlf-checkout"
        subprocess.run(
            ["git", "clone", "--quiet", "--local", "--no-hardlinks", "--no-checkout",
             str(repo), str(clone)], check=True
        )
        subprocess.run(
            ["git", "-C", str(clone), "-c", "core.autocrlf=true",
             "checkout", "--quiet", "--force", "HEAD"], check=True
        )

        canonical = {path: package.repo_bytes(path) for path in package.REPO_FILES}
        for path, data in canonical.items():
            # Force CRLF even when a global Git attribute/config suppresses it.
            crlf = data.replace(b"\r\n", b"\n").replace(b"\n", b"\r\n")
            (clone / path).write_bytes(crlf)
            self.assertNotEqual(data, crlf, path)

        binary = self.directory / "rx-lsp.exe"
        binary.write_bytes(b"fixture binary")
        output = self.directory / "packages"
        with patch.object(package, "ROOT", clone):
            for path, expected in canonical.items():
                self.assertEqual(expected, package.repo_bytes(path))
            # Exercise the real archive writer; just avoid executing a fake
            # binary or invoking Cargo for dependency notices in this fixture.
            with patch.object(package, "command", return_value=f"rx-lsp {package.version()}"), \
                    patch.object(package, "licenses",
                                 side_effect=lambda z, target: package.put(
                                     z, "licenses/rust/COPYRIGHT-library.html", b"fixture")):
                archive = package.make("windows-x86_64", binary, output)

        # The original checkout's blob verification must accept the archive
        # made on the checkout with CRLF working files.
        package.verify_one("windows-x86_64", archive)
        with zipfile.ZipFile(archive) as z:
            for path, expected in canonical.items():
                self.assertEqual(expected, z.read(path))

    def test_noncanonical_license_refused(self):
        data = package.repo_bytes("LICENSE")
        crlf = data.replace(b"\r\n", b"\n").replace(b"\n", b"\r\n")
        self.assertNotEqual(data, crlf)
        archive = self.fixture("windows-x86_64", overrides={"LICENSE": crlf})
        with self.assertRaisesRegex(ValueError, r"repository file mismatch \(LICENSE\)"):
            package.verify_one("windows-x86_64", archive)

    def test_modified_other_repo_files_refused(self):
        for platform, path in (("linux-x86_64", "README.md"),
                               ("macos-aarch64", "editors/rx-lsp.json")):
            archive = self.fixture(platform, overrides={path: b"not the committed bytes"})
            with self.assertRaisesRegex(ValueError, "repository file mismatch"):
                package.verify_one(platform, archive)

    def test_wrong_platform_refused(self):
        archive = self.fixture("linux-x86_64")
        with self.assertRaises(ValueError):
            package.verify_one("linux-aarch64", archive)


if __name__ == "__main__":
    unittest.main()