"""A local LSP peer for scripts/verify-problem-preview.ps1. No network I/O."""
import json
from pathlib import Path
import sys


def packets():
    stream = sys.stdin.buffer
    while header := stream.readline():
        size = None
        while header.strip():
            if header.lower().startswith(b"content-length:"):
                size = int(header.split(b":", 1)[1])
            header = stream.readline()
        if not size:
            return
        yield json.loads(stream.read(size))


def send(**packet):
    data = json.dumps({"jsonrpc": "2.0", **packet}).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()


def span(line):
    return {"start": {"line": line, "character": 1}, "end": {"line": line, "character": 4}}


def report(uri, number, previous):
    entry = {"uri": uri, "version": None, "resultId": f"ws{number}"}
    if Path("clear").exists():
        return {**entry, "kind": "full", "items": [], "resultId": f"clean{number}"}
    if entry["resultId"] in previous:
        return {**entry, "kind": "unchanged"}
    item = {
        "range": span(number),
        "severity": number,
        "source": "sample",
        "code": f"D{number}",
        "message": "Missing value" if number == 1 else "Unreachable code",
        "data": {"key": number},
    }
    if number == 1:
        item["relatedInformation"] = [{
            "location": {"uri": (Path.cwd() / "src/main.rs").as_uri(), "range": span(0)},
            "message": "Declared here",
        }]
    return {**entry, "kind": "full", "items": [item]}


def main():
    for packet in packets():
        method = packet.get("method")
        if method == "exit":
            return
        if not method:
            continue
        params = packet.get("params", {})
        with open("events.jsonl", "a", encoding="utf-8") as log:
            log.write(json.dumps({"method": method, "params": params}) + "\n")
        if "id" not in packet:
            continue
        result = None
        if method == "initialize":
            result = {"capabilities": {
                "textDocumentSync": 1,
                "diagnosticProvider": {
                    "identifier": "sample", "workspaceDiagnostics": True, "interFileDependencies": False
                },
            }}
        elif method == "textDocument/diagnostic":
            result = {"kind": "full", "items": [], "resultId": "document"}
        elif method == "workspace/diagnostic":
            assert params["identifier"] == "sample"
            previous = {i["value"] for i in params["previousResultIds"]}
            assert previous <= {"ws1", "ws2", "clean1", "clean2"}
            one = report((Path.cwd() / "src/alpha.rs").as_uri(), 1, previous)
            two = report((Path.cwd() / "src/beta.rs").as_uri(), 2, previous)
            send(method="$/progress", params={
                "token": params["partialResultToken"], "value": {"items": [one]}
            })
            result = {"items": [two]}
        send(id=packet["id"], result=result)


if __name__ == "__main__":
    main()
