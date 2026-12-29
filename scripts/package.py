"""Assemble an offline editor bundle from the five release builds (Python 3.11+)."""
import hashlib
import json
import os
import subprocess
import tomllib
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DIST = ROOT / "target/dist"
TARGETS = {
    "linux-x86_64": "x86_64-unknown-linux-musl",
    "linux-aarch64": "aarch64-unknown-linux-musl",
    "macos-x86_64": "x86_64-apple-darwin",
    "macos-aarch64": "aarch64-apple-darwin",
    "windows-x86_64": "x86_64-pc-windows-gnu",
}


def command(*args):
    return subprocess.check_output(args, cwd=ROOT, text=True).strip()


def put(z, path, data, executable=False):
    info = zipfile.ZipInfo("rx-lsp/" + path)
    info.create_system = 3
    info.external_attr = (0o100755 if executable else 0o100644) << 16
    z.writestr(info, data, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)


def licenses(z):
    cargo = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    packages = command("cargo", "tree", "--offline", "--locked",
                       "--prefix", "none", "--edges", "normal").splitlines()
    for entry in sorted(set(packages[1:])):
        crate, version = entry.split()[:2]
        name = f"{crate}-{version[1:]}"
        notice = next((cargo / "registry/src").glob(f"*/{name}/LICENSE-MIT"))
        put(z, f"licenses/{name}.txt", notice.read_bytes())
    rust = Path(command("rustc", "--print", "sysroot")) / "share/doc/rust"
    put(z, "licenses/COPYRIGHT-library.html", (rust / "COPYRIGHT-library.html").read_bytes())
    for notice in sorted((rust / "licenses").glob("*.txt")):
        put(z, "licenses/licenses/" + notice.name, notice.read_bytes())
    libc = Path(json.loads(command("zig", "env"))["lib_dir"]) / "libc"
    put(z, "licenses/musl.txt", (libc / "musl/COPYRIGHT").read_bytes())
    put(z, "licenses/mingw-w64.txt", (libc / "mingw/COPYING").read_bytes())


def main():
    DIST.mkdir(parents=True, exist_ok=True)
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
    config = json.loads((ROOT / "editors/rx-lsp.json").read_text())
    config.update(version=version, platforms={})
    src = max(path.stat().st_mtime for path in (ROOT / "src").rglob("*.rs"))
    archive = DIST / f"rx-lsp-{version}.zip"
    with zipfile.ZipFile(archive, "w") as z:
        for platform, target in TARGETS.items():
            name = "rx-lsp.exe" if platform.startswith("windows") else "rx-lsp"
            binary = ROOT / "target" / target / "release" / name
            if binary.stat().st_mtime < src:
                raise ValueError(f"outdated build: {binary}")
            data = binary.read_bytes()
            entry = f"bin/{platform}/{name}"
            config["platforms"][platform] = {
                "path": entry, "bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()
            }
            put(z, entry, data, executable=True)
        licenses(z)
        for path in ("LICENSE", "README.md", "scripts/benchmark.py", "tests/languages.json", "tests/neovim.lua"):
            put(z, path, (ROOT / path).read_bytes())
        put(z, "editors/neovim.lua", (ROOT / "editors/neovim.lua").read_bytes())
        put(z, "editors/rx-lsp.json", (ROOT / "editors/rx-lsp.json").read_bytes())
        manifest = json.dumps(config, ensure_ascii=False, indent=2) + "\n"
        put(z, "manifest.json", manifest.encode())
        (DIST / "manifest.json").write_text(manifest, encoding="utf-8")
    print(archive)


if __name__ == "__main__":
    main()
