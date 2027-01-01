"""Send one edit from a Rust session while the foreground tab is plain text."""
import json
from pathlib import Path
import runpy
import threading

wire = runpy.run_path(str(Path(__file__).with_name("workspace-diagnostics-peer.py")))
stopping = threading.Event()
writing = threading.Lock()


def send(**packet):
    with writing:
        wire["send"](**packet)


def edit_background(doc):
    # Keep processing stdio while UI Automation opens the other editor.
    marker = Path("background-ready")
    while not stopping.wait(0.05):
        if marker.is_file():
            send(id="background", method="workspace/applyEdit", params={
                "label": "Edit background Rust file",
                "edit": {"documentChanges": [{
                    "textDocument": {"uri": doc["uri"], "version": doc["version"]},
                    "edits": [{"range": {"start": {"line": 1, "character": 4},
                                         "end": {"line": 1, "character": 17}},
                               "newText": "background_call"}],
                }]},
            })
            return


worker = None
try:
    for packet in wire["packets"]():
        with open("events.jsonl", "a", encoding="utf8") as trace:
            print(json.dumps(packet), file=trace)
        method = packet.get("method")
        if method == "exit":
            break
        if method is None:
            continue
        if "id" in packet:
            if method == "shutdown":
                stopping.set()
            result = {"capabilities": {"textDocumentSync": 1}} if method == "initialize" else None
            send(id=packet["id"], result=result)
        elif worker is None and method == "textDocument/didOpen":
            doc = packet["params"]["textDocument"]
            if doc["uri"].endswith("/src/main.rs"):
                worker = threading.Thread(target=edit_background, args=(doc,))
                worker.start()
finally:
    stopping.set()
    if worker is not None:
        worker.join()
