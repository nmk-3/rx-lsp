"""Package and verify one native rx-lsp release archive per supported platform."""
import argparse
import hashlib
import json
import re
import subprocess
import tomllib
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REPO_FILES = ("LICENSE", "README.md", "editors/rx-lsp.json")
PLATFORMS = {
    "linux-x86_64": "x86_64-unknown-linux-gnu",
    "linux-aarch64": "aarch64-unknown-linux-gnu",
    "macos-x86_64": "x86_64-apple-darwin",
    "macos-aarch64": "aarch64-apple-darwin",
    "windows-x86_64": "x86_64-pc-windows-msvc",
}


def version():
    data = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]
    lock = tomllib.loads((ROOT / "Cargo.lock").read_text(encoding="utf-8"))
    value = data["version"]
    if data["name"] != "rx-lsp" or not re.fullmatch(r"(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)", value):
        raise ValueError("expected stable numeric rx-lsp version")
    own = [p for p in lock["package"] if p["name"] == "rx-lsp" and "source" not in p]
    if len(own) != 1 or own[0]["version"] != value:
        raise ValueError("Cargo.lock version does not match Cargo.toml")
    return value


def sha(data):
    return hashlib.sha256(data).hexdigest()


def filename(platform):
    return f"rx-lsp-v{version()}-{platform}.zip"


def command(*args):
    return subprocess.check_output(args, cwd=ROOT, encoding="utf-8").strip()


def repo_bytes(path):
    # Use committed blob bytes, not the working tree, whose line endings can
    # differ across native runner checkouts (for example core.autocrlf=true).
    # Git does not perform checkout filters for cat-file.
    if path not in REPO_FILES:
        raise ValueError(f"unexpected repository file: {path}")
    return subprocess.check_output(
        ["git", "cat-file", "blob", f"HEAD:{path}"], cwd=ROOT
    )


def put(z, name, data, executable=False):
    info = zipfile.ZipInfo(name)
    info.create_system = 3
    info.external_attr = (0o100755 if executable else 0o100644) << 16
    z.writestr(info, data, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)


def licenses(z, target):
    metadata = json.loads(command("cargo", "metadata", "--locked", "--offline",
                                  "--format-version", "1", "--filter-platform", target))
    for package in sorted(metadata["packages"], key=lambda p: (p["name"], p["version"])):
        if not package["source"]:
            continue
        path = Path(package["manifest_path"]).parent
        notices = sorted(f for f in path.iterdir() if f.is_file() and
                         f.name.upper().startswith(("LICENSE", "COPYING", "NOTICE", "COPYRIGHT")))
        if not notices:
            raise ValueError(f"no dependency license notices: {package['name']}")
        for notice in notices:
            put(z, f"licenses/{package['name']}-{package['version']}/{notice.name}", notice.read_bytes())
    rust = Path(command("rustc", "--print", "sysroot")) / "share/doc/rust"
    put(z, "licenses/rust/COPYRIGHT-library.html", (rust / "COPYRIGHT-library.html").read_bytes())
    for notice in sorted((rust / "licenses").glob("*.txt")):
        put(z, f"licenses/rust/{notice.name}", notice.read_bytes())


def make(platform, binary, output):
    target = PLATFORMS[platform]
    name = "rx-lsp.exe" if platform.startswith("windows") else "rx-lsp"
    data = binary.read_bytes()
    if binary.name != name or not data:
        raise ValueError("wrong or empty executable")
    if command(str(binary.resolve()), "--version") != f"rx-lsp {version()}":
        raise ValueError("built executable version mismatch")
    output.mkdir(parents=True, exist_ok=True)
    archive = output / filename(platform)
    manifest = {"version": version(), "platform": platform, "target": target,
                "binary": name, "bytes": len(data), "sha256": sha(data)}
    with zipfile.ZipFile(archive, "x") as z:
        put(z, name, data, executable=True)
        for path in REPO_FILES:
            put(z, path, repo_bytes(path))
        licenses(z, target)
        put(z, "manifest.json", (json.dumps(manifest, indent=2) + "\n").encode())
    verify_one(platform, archive)
    return archive


def verify_one(platform, archive):
    name = "rx-lsp.exe" if platform.startswith("windows") else "rx-lsp"
    expected = {"version": version(), "platform": platform, "target": PLATFORMS[platform],
                "binary": name}
    with zipfile.ZipFile(archive) as z:
        names = z.namelist()
        required = {name, *REPO_FILES, "manifest.json",
                    "licenses/rust/COPYRIGHT-library.html"}
        if (len(names) != len(set(names)) or not required <= set(names)
                or any(n not in required and not re.fullmatch(r"licenses/[\w.+-]+/[\w.+-]+", n) for n in names)):
            raise ValueError(f"unexpected archive entries: {archive}")
        manifest = json.loads(z.read("manifest.json"))
        binary = z.read(name)
        expected.update(bytes=len(binary), sha256=sha(binary))
        if not binary or manifest != expected or z.testzip() is not None:
            raise ValueError(f"invalid package: {archive}")
        for path in REPO_FILES:
            if z.read(path) != repo_bytes(path):
                raise ValueError(f"repository file mismatch ({path}): {archive}")
        if z.getinfo(name).external_attr >> 16 & 0o111 != 0o111:
            raise ValueError(f"executable mode missing: {archive}")
    return sha(archive.read_bytes())


def collect(directory, write):
    expected = {filename(platform) for platform in PLATFORMS}
    if not write:
        expected.add("SHA256SUMS")
    actual = {p.name for p in directory.iterdir()}
    if expected != actual:
        raise ValueError(f"unexpected release asset set: {actual ^ expected}")
    sums = "".join(f"{verify_one(platform, directory / filename(platform))}  {filename(platform)}\n"
                   for platform in sorted(PLATFORMS))
    path = directory / "SHA256SUMS"
    if write:
        with path.open("x", encoding="ascii", newline="\n") as output:
            output.write(sums)
    elif path.read_bytes() != sums.encode("ascii"):
        raise ValueError("SHA256SUMS mismatch")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    guard = sub.add_parser("guard")
    guard.add_argument("--tag")
    package = sub.add_parser("package")
    package.add_argument("platform", choices=PLATFORMS)
    package.add_argument("binary", type=Path)
    package.add_argument("output", type=Path)
    for action in ("collect", "verify"):
        p = sub.add_parser(action)
        p.add_argument("directory", type=Path)
    args = parser.parse_args()
    if args.action == "guard":
        if args.tag is not None and args.tag != "v" + version():
            raise ValueError("tag does not match Cargo version")
        print(version())
    elif args.action == "package":
        print(make(args.platform, args.binary, args.output))
    else:
        collect(args.directory, args.action == "collect")


if __name__ == "__main__":
    main()