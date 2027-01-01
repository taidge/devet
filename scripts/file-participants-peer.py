"""Stdio LSP fixture for a rename with a pre-operation text edit."""
import json
from pathlib import Path
import runpy


wire = runpy.run_path(str(Path(__file__).with_name("workspace-diagnostics-peer.py")))
src = Path.cwd() / "src"
main = src / "main.rs"
renamed = src / "renamed.rs"
other = src / "other.rs"
filters = {"filters": [{"scheme": "file", "pattern": {"glob": "**/*.rs", "matches": "file"}}]}

for packet in wire["packets"]():
    method = packet.get("method")
    # Record the state visible to the server at the protocol boundary. A later
    # filesystem assertion in the UI process alone would miss an early did.
    if method in ("workspace/willRenameFiles", "workspace/didRenameFiles"):
        packet["observed"] = {"main": main.exists(), "renamed": renamed.exists(),
                              "other": other.read_text(encoding="utf-8")}
    with open("events.jsonl", "a", encoding="utf-8") as trace:
        print(json.dumps(packet), file=trace)
    if method == "exit":
        break
    if method is None or "id" not in packet:
        continue

    result = None
    if method == "initialize":
        result = {"capabilities": {
            "textDocumentSync": 1,
            "codeActionProvider": True,
            "workspace": {"fileOperations": {"willRename": filters, "didRename": filters}},
        }}
    elif method == "textDocument/codeAction":
        result = [{"title": "Move active source file", "kind": "refactor", "edit": {
            "documentChanges": [{"kind": "rename", "oldUri": main.as_uri(), "newUri": renamed.as_uri()}]
        }}]
    elif method == "workspace/willRenameFiles":
        result = {"documentChanges": [{
            "textDocument": {"uri": other.as_uri(), "version": None},
            "edits": [{
                "range": {"start": {"line": 0, "character": 3},
                          "end": {"line": 0, "character": 16}},
                "newText": "renamed_helper",
            }],
        }]}
    wire["send"](id=packet["id"], result=result)
