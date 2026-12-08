"""Local read-only navigation pilot for trusted Cargo workspaces."""

import argparse
import json
import os
from pathlib import Path
import queue
import signal
import subprocess
import sys
import threading
import time
from urllib.parse import urlsplit
from urllib.request import url2pathname


def receive(pipe, inbox):
    try:
        while True:
            header = pipe.readline(4096)
            if not header.lower().startswith(b"content-length:"):
                raise ValueError("rust-analyzer closed stdout or sent an invalid frame")
            length = int(header.split(b":", 1)[1])
            if not 0 < length <= 16 * 1024 * 1024:
                raise ValueError("rust-analyzer frame exceeds the pilot limit")
            while (header := pipe.readline(4096)) not in (b"\r\n", b"\n"):
                if not header or not header.endswith(b"\n"):
                    raise ValueError("Incomplete rust-analyzer header")
            inbox.put(json.loads(pipe.read(length)))
    except (OSError, ValueError) as error:
        inbox.put(error)


class Analyzer:
    def __init__(self, process, timeout):
        self.process = process
        self.inbox = queue.SimpleQueue()
        self.timeout = timeout
        self.serial = 0
        self.status = {}
        threading.Thread(target=receive, args=(process.stdout, self.inbox), daemon=True).start()

    def send(self, **message):
        payload = json.dumps({"jsonrpc": "2.0", **message}).encode()
        self.process.stdin.write(f"Content-Length: {len(payload)}\r\n\r\n".encode() + payload)
        self.process.stdin.flush()

    def next(self, deadline, waiting):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise ValueError(waiting)
        try:
            message = self.inbox.get(timeout=remaining)
        except queue.Empty:
            raise ValueError(waiting) from None
        if isinstance(message, Exception):
            raise message
        if message.get("method") == "experimental/serverStatus":
            self.status = message["params"]
        if "id" in message and "method" in message:
            self.send(id=message["id"], error={"code": -32601, "message": "Unsupported client request"})
        return message

    def request(self, method, params):
        self.serial += 1
        self.send(id=self.serial, method=method, params=params)
        deadline = time.monotonic() + self.timeout
        while True:
            message = self.next(deadline, f"rust-analyzer timed out during {method}")
            if message.get("id") == self.serial and "method" not in message:
                if "error" in message:
                    raise ValueError(f"{method}: {message['error']['message']}")
                return message["result"]

    def initialize(self, root):
        self.request("initialize", {
            "processId": os.getpid(),
            "rootUri": root.as_uri(),
            "workspaceFolders": [{"uri": root.as_uri(), "name": root.name}],
            "capabilities": {"experimental": {"serverStatusNotification": True}},
            "initializationOptions": {
                "cargo": {"buildScripts": {"enable": False}},
                "procMacro": {"enable": False},
                "checkOnSave": False,
            },
        })
        self.send(method="initialized", params={})
        deadline = time.monotonic() + self.timeout
        while not self.status.get("quiescent"):
            self.next(deadline, "rust-analyzer index is not ready (timeout)")
        if self.status.get("health") != "ok":
            raise ValueError("rust-analyzer workspace is not ready: " + str(self.status.get("message")))


def locations(result, root):
    if isinstance(result, dict):
        result = [result]
    out = []
    for location in result or []:
        uri = urlsplit(location.get("targetUri") or location["uri"])
        if uri.scheme != "file" or uri.netloc:
            continue
        path = Path(url2pathname(uri.path)).resolve()
        if path.is_relative_to(root):
            out.append({"path": path.relative_to(root).as_posix(),
                        "range": location.get("targetSelectionRange") or location["range"]})
    return out


def position(root, query):
    name, line, column = query.rsplit(":", 2)
    path = (root / name).resolve(strict=True)
    if not path.is_relative_to(root) or path.suffix != ".rs" or not path.is_file():
        raise ValueError("Expected a Rust file inside the workspace")
    line, column = int(line), int(column)
    lines = path.read_text(encoding="utf-8").split("\n")
    if not 1 <= line <= len(lines) or not 1 <= column <= len(lines[line - 1].rstrip("\r")):
        raise ValueError(f"Position is outside the source file: {query}")
    prefix = lines[line - 1][:column - 1]
    return {"textDocument": {"uri": path.as_uri()}, "position": {
        "line": line - 1, "character": len(prefix.encode("utf-16-le")) // 2,
    }}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="Trusted Cargo workspace root")
    parser.add_argument("positions", nargs="+", metavar="FILE:LINE:COLUMN",
                        help="One-based line and Unicode character column")
    parser.add_argument("--timeout", type=int, default=90, help="Seconds per LSP phase")
    args = parser.parse_args()
    if not 1 <= args.timeout <= 300:
        parser.error("--timeout must be between 1 and 300 seconds")
    try:
        root = args.root.resolve(strict=True)
        if not (root / "Cargo.toml").is_file():
            raise ValueError("Expected Cargo.toml at the workspace root")
        positions = [position(root, query) for query in args.positions]
        try:
            version = subprocess.run(["rust-analyzer", "--version"], capture_output=True,
                                     text=True, cwd=root, timeout=10)
        except FileNotFoundError:
            raise ValueError("rust-analyzer is not installed; install it with rustup component add rust-analyzer") from None
        if version.returncode:
            raise ValueError("rust-analyzer is unavailable: " + version.stderr.strip())
        start = time.monotonic()
        with subprocess.Popen(["rust-analyzer"], cwd=root, stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, start_new_session=os.name == "posix",
                              env={**os.environ, "CARGO_NET_OFFLINE": "true"}) as process:
            try:
                analyzer = Analyzer(process, args.timeout)
                analyzer.initialize(root)
                indexed = time.monotonic() - start
                results = []
                for query, params in zip(args.positions, positions):
                    start = time.monotonic()
                    definitions = analyzer.request("textDocument/definition", params)
                    references = analyzer.request("textDocument/references", {
                        **params, "context": {"includeDeclaration": False},
                    })
                    results.append({"input": query, "definitions": locations(definitions, root),
                                    "references": locations(references, root),
                                    "seconds": round(time.monotonic() - start, 3)})
                print(json.dumps({"server": version.stdout.strip(), "ready_seconds": round(indexed, 3),
                                  "results": results}, ensure_ascii=False, indent=2))
            finally:
                # On POSIX terminate Cargo and its children along with the analyzer.
                if os.name == "posix":
                    try:
                        os.killpg(process.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                else:
                    process.kill()
    except (OSError, ValueError, subprocess.TimeoutExpired) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
