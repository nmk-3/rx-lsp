"""Exercise a packaged LSP over stdio. Requires only the Python standard library."""

import argparse
import json
import statistics
import subprocess
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SAMPLES = json.loads((ROOT / "tests/languages.json").read_text(encoding="utf-8"))
URI = "file:///rx-lsp-sample"


def require(condition, detail):
    if not condition:
        raise RuntimeError(f"LSP validation failed: {detail}")


class Client:
    def __init__(self, cmd):
        self.proc = subprocess.Popen(
            [*cmd, "--stdio"], stdin=subprocess.PIPE, stdout=subprocess.PIPE
        )

    def send(self, method, params, request=None):
        frame = dict(jsonrpc="2.0", method=method, params=params)
        if request is not None:
            frame["id"] = request
        body = json.dumps(frame, ensure_ascii=False).encode()
        self.proc.stdin.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
        self.proc.stdin.flush()

    def receive(self):
        size = None
        while True:
            line = self.proc.stdout.readline()
            if not line:
                raise EOFError("server stopped before sending a response")
            if not line.strip():
                break
            key, value = line.split(b":", 1)
            if key.lower() == b"content-length":
                size = int(value)
        require(size is not None, 'size is not None')
        msg = json.loads(self.proc.stdout.read(size))
        require('error' not in msg, msg)
        return msg

    def request(self, method, params):
        self.send(method, params, 1)
        msg = self.receive()
        require(msg['id'] == 1, "msg['id'] == 1")
        return msg["result"]

    def diagnostics(self):
        msg = self.receive()
        require(msg['method'] == 'textDocument/publishDiagnostics', "msg['method'] == 'textDocument/publishDiagnostics'")
        require(msg['params']['uri'] == URI, "msg['params']['uri'] == URI")
        return msg["params"]["diagnostics"]

    def open(self, lang, text):
        self.version = 1
        self.send("textDocument/didOpen", dict(textDocument=dict(
            uri=URI, languageId=lang, version=self.version, text=text
        )))
        return self.diagnostics()

    def change(self, edits):
        self.version += 1
        self.send("textDocument/didChange", dict(
            textDocument=dict(uri=URI, version=self.version), contentChanges=edits
        ))
        return self.diagnostics()

    def close(self):
        self.send("textDocument/didClose", dict(textDocument=dict(uri=URI)))
        require(not self.diagnostics(), 'not self.diagnostics()')

    def peak_kib(self):
        status = Path(f"/proc/{self.proc.pid}/status")
        if status.exists():
            for row in status.read_text().splitlines():
                if row.startswith("VmHWM:"):
                    return row.split()[1]
        return "n/a"

    def __enter__(self):
        result = self.request("initialize", dict(capabilities={}, processId=None, rootUri=None))
        require(result['capabilities']['textDocumentSync']['change'] == 2, "result['capabilities']['textDocumentSync']['change'] == 2")
        self.send("initialized", {})
        return self

    def __exit__(self, kind, exc, trace):
        try:
            if kind is None:
                self.request("shutdown", None)
                self.send("exit", None)
                require(self.proc.wait(timeout=10) == 0, 'self.proc.wait(timeout=10) == 0')
        finally:
            if self.proc.poll() is None:
                self.proc.kill()
                self.proc.wait()
            self.proc.stdin.close()
            self.proc.stdout.close()


def smoke(cmd):
    with Client(cmd) as client:
        for lang, (before, after) in SAMPLES.items():
            errors = client.open(lang, before)
            require(len(errors) == 1, (lang, errors))
            point = errors[0]["range"]["start"]
            require(point == dict(line=0, character=before.rindex('(')), (lang, point))
            hint = client.request("textDocument/hover", dict(
                textDocument=dict(uri=URI), position=point
            ))
            require(hint and hint['contents']['value'], lang)
            edit = dict(range=dict(start=dict(line=0, character=0),
                                   end=dict(line=0, character=len(before))), text=after)
            require(not client.change([edit]), lang)
            client.close()
        print(f"PASS: {len(SAMPLES)} languages, diagnostics, hover, incremental edits and close")


def measure(cmd, lang, line, rows, steps):
    text = (line + "\n") * rows
    middle = rows // 2
    start = dict(line=middle, character=0)
    with Client(cmd) as client:
        t = time.perf_counter()
        errors = client.open(lang, text)
        require(not errors, (lang, errors[:1]))
        elapsed = (time.perf_counter() - t) * 1000
        result = [lang, rows, len(text.encode()), round(elapsed, 2)]
        for char in [" ", "\n"]:
            samples = []
            end = (dict(line=middle, character=1) if char == " "
                   else dict(line=middle + 1, character=0))
            for step in range(steps):
                edit = dict(range=dict(start=start, end=end if step % 2 else start),
                            text="" if step % 2 else char)
                t = time.perf_counter()
                errors = client.change([edit])
                samples.append((time.perf_counter() - t) * 1000)
                require(not errors, (lang, errors[:1]))
            result.append(round(statistics.median(samples), 3))
        result.append(client.peak_kib())
        client.close()
        print(*result, sep=",", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--smoke-only", action="store_true")
    parser.add_argument("--rows", type=int, default=10000)
    parser.add_argument("--steps", type=int, default=60, help="even number of edits")
    parser.add_argument("--language", choices=SAMPLES)
    parser.add_argument("command", nargs="+", help="server path, optionally preceded by an emulator")
    args = parser.parse_args()
    if args.rows < 1 or args.steps < 2 or args.steps % 2:
        parser.error("rows must be positive and steps must be positive and even")
    smoke(args.command)
    if not args.smoke_only:
        print("language,rows,bytes,open_ms,space_median_ms,newline_median_ms,peak_rss_KiB")
        for lang, (_, line) in SAMPLES.items():
            if args.language is None or args.language == lang:
                measure(args.command, lang, line, args.rows, args.steps)


if __name__ == "__main__":
    main()
