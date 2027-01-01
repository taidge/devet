"""One server-initiated, versioned two-file edit for -GroupEdits."""
import json
from pathlib import Path
import runpy

wire = runpy.run_path(str(Path(__file__).with_name("workspace-diagnostics-peer.py")))
send = wire["send"]


def replace(uri, version, line, column, old, new):
    return {
        "textDocument": {"uri": uri, "version": version},
        "edits": [{
            "range": {"start": {"line": line, "character": column},
                      "end": {"line": line, "character": column + len(old)}},
            "newText": new,
        }],
    }


requested = False
for packet in wire["packets"]():
    with open("events.jsonl", "a", encoding="utf8") as trace:
        print(json.dumps(packet), file=trace)
    method = packet.get("method")
    if method == "exit":
        break
    if method is None:
        continue  # Never reply to the response to our own request.
    if "id" in packet:
        result = {"capabilities": {"textDocumentSync": 1}} if method == "initialize" else None
        send(id=packet["id"], result=result)
    elif not requested and method == "textDocument/didOpen":
        doc = packet["params"]["textDocument"]
        main = doc["uri"]
        if not main.endswith("/src/main.rs"):
            continue
        requested = True
        other = main.rsplit("/", 1)[0] + "/other.rs"
        send(id="group", method="workspace/applyEdit", params={
            "label": "Update two documents",
            "edit": {"documentChanges": [
                replace(main, doc["version"], 1, 4, "caller_before", "group_caller"),
                replace(other, None, 0, 3, "target_helper", "group_target"),
            ]},
        })
