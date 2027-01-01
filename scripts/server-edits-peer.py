"""Isolated stdio fixture for verify-reference-peek.ps1 -ServerEdits."""
import json
from pathlib import Path
import runpy

wire = runpy.run_path(str(Path(__file__).with_name("workspace-diagnostics-peer.py")))
send = wire["send"]


def change(line, width, text):
    return {
        "range": {"start": {"line": line, "character": 4}, "end": {"line": line, "character": 4 + width}},
        "newText": text,
    }


def request(token, label, documents, annotations=None):
    edit = {"documentChanges": documents}
    if annotations:
        edit["changeAnnotations"] = annotations
    send(id=token, method="workspace/applyEdit", params={"label": label, "edit": edit})


def rewrite(token, label, version, marker):
    request(token, label, [{"textDocument": {"uri": main, "version": version},
                            "edits": [change(1, 13, marker)]}])


main = None
generated = None
approved = False
created = False
changes = 0
answers = set()
for packet in wire["packets"]():
    with open("events.jsonl", "a", encoding="utf8") as trace:
        print(json.dumps(packet), file=trace)
    method = packet.get("method")
    if method == "exit":
        break
    if method is None:
        # A response must never receive a response. The desktop verifier also
        # counts duplicates in the trace, including late ones during shutdown.
        token = packet.get("id")
        if token in answers:
            continue
        answers.add(token)
        if token == "stale":
            rewrite("cancel", "Cancel this change", version, "cancelled_edit")
            rewrite(591, "Concurrent request", version, "concurrent_edit")
        if not approved and {"cancel", 591} <= answers:
            approved = True
            first = {**change(1, 13, "server_before"), "annotationId": "check"}
            request("approve", "Update both calls", [
                {"textDocument": {"uri": main, "version": version},
                 "edits": [first, change(2, 12, "server_after")]}
            ], {"check": {"label": "Confirm first call", "needsConfirmation": True}})
    elif "id" in packet:
        result = {"capabilities": {"textDocumentSync": 1}} if method == "initialize" else None
        send(id=packet["id"], result=result)
    elif method == "textDocument/didOpen":
        doc = packet["params"]["textDocument"]
        if main is None and doc["uri"].endswith("/src/main.rs"):
            main = doc["uri"]
            generated = main.rsplit("/", 1)[0] + "/generated.rs"
            version = doc["version"]
            rewrite("stale", "Invalid document version", version + 99, "stale_edit")
    elif method == "textDocument/didChange" and packet["params"]["textDocument"]["uri"] == main:
        changes += 1
    elif method == "textDocument/didClose" and packet["params"]["textDocument"]["uri"] == generated:
        # The original version is genuinely stale after the edit and undo.
        # Its response is a barrier before the desktop test closes the app.
        rewrite("barrier", "Previous version", version, "late_edit")

    # didChange and the successful response need not be received in the
    # same order. Wait for both and the user's undo before the next review.
    if not created and changes == 2 and "approve" in answers:
        created = True
        request("create", "Add generated module", [
            {"kind": "create", "uri": generated},
            {"textDocument": {"uri": generated, "version": None}, "edits": [
                {"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}},
                 "newText": "fn from_server() {}\n"}]}
        ])
