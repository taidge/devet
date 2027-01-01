"""Local LSP fixture for verify-reference-peek.ps1, using stdio only."""
import json
from pathlib import Path
import runpy

wire = runpy.run_path(str(Path(__file__).with_name("workspace-diagnostics-peer.py")))
src = Path.cwd() / "src"
main = (src / "main.rs").as_uri()
other = (src / "other.rs").as_uri()
navigation = Path("navigation").exists()
hierarchy = Path("hierarchy").exists()
completion = Path("completion").exists()
resources = Path("resource-edits").exists()
paths = Path("path-edits").exists()
actions = paths or resources or Path("code-actions").exists()


def span(line, start, end):
    return {"start": {"line": line, "character": start}, "end": {"line": line, "character": end}}


declaration = {"uri": main, "range": span(0, 0, 7)}
usage = {"uri": other, "range": span(0, 3, 16)}
pair = [{"uri": main, "range": span(1, 4, 17)}, usage]

for packet in wire["packets"]():
    with open("events.jsonl", "a", encoding="utf8") as trace:
        print(json.dumps(packet), file=trace)
    method = packet.get("method")
    if method == "exit":
        break
    if completion and method == "textDocument/didOpen":
        doc = packet["params"]["textDocument"]
        if doc["uri"] == other:
            wire["send"](method="textDocument/publishDiagnostics", params={
                "uri": other, "version": doc["version"], "diagnostics": [
                    {"range": span(0, 3, 16), "severity": 2, "message": "Preview target warning"}]})
    if "id" not in packet:
        continue
    result = None
    if method == "initialize":
        result = {"capabilities": {"textDocumentSync": 1, "definitionProvider": True, "referencesProvider": True}}
        if actions:
            result["capabilities"].update(codeActionProvider={"resolveProvider": True}, renameProvider={"prepareProvider": True})
        if completion:
            result["capabilities"].update(hoverProvider=True, signatureHelpProvider={"triggerCharacters": ["(", ","]},
                                          completionProvider={}, semanticTokensProvider={
                "legend": {"tokenTypes": ["function"], "tokenModifiers": []}, "full": True})
        if hierarchy:
            result["capabilities"].update(callHierarchyProvider=True, typeHierarchyProvider=True)
        if navigation:
            result["capabilities"].update(implementationProvider=True, typeDefinitionProvider=True,
                                          codeLensProvider={"resolveProvider": False})
    elif completion and method == "textDocument/semanticTokens/full":
        result = {"data": [0, 3, 4, 0, 0]}
    elif actions and method == "textDocument/prepareRename":
        result = {"range": span(0, 0, 7), "placeholder": "main"}
    elif actions and method == "textDocument/rename":
        result = {"changes": {main: [{"range": span(0, 3, 7), "newText": packet["params"]["newName"]}]}}
    elif paths and method == "textDocument/codeAction":
        result = [{"title": "Move active source file", "kind": "refactor", "edit": {
            "documentChanges": [{"kind": "rename", "oldUri": main, "newUri": (src / "renamed.rs").as_uri()}]}}]
    elif resources and method == "textDocument/codeAction":
        created = (src / "generated.rs").as_uri()
        moved = (src / "moved.rs").as_uri()
        intermediate = (src / "intermediate.rs").as_uri()
        excluded = (src / "excluded.rs").as_uri()
        result = [{"title": "Extract helper file", "kind": "refactor", "edit": {
            "changeAnnotations": {"file": {"label": "Move helper module", "needsConfirmation": True}},
            "documentChanges": [
                {"kind": "create", "uri": created},
                {"textDocument": {"uri": created, "version": None},
                 "edits": [{"range": span(0, 0, 0), "newText": "fn generated() {}\n"}]},
                {"kind": "rename", "oldUri": other, "newUri": intermediate, "annotationId": "file"},
                {"kind": "rename", "oldUri": intermediate, "newUri": moved},
                {"kind": "create", "uri": excluded},
                {"textDocument": {"uri": moved, "version": None},
                 "edits": [{"range": span(0, 3, 16), "newText": "moved_helper"}]},
                {"textDocument": {"uri": main, "version": None},
                 "edits": [{"range": span(1, 4, 17), "newText": "generated"},
                           {"range": span(2, 4, 16), "newText": "excluded_call"}]}
            ]}}, {"title": "Remove helper file", "kind": "refactor", "edit": {
                "documentChanges": [{"kind": "delete", "uri": other}]}}]
    elif actions and method == "textDocument/codeAction":
        result = [
            {"title": "Replace helper", "kind": "quickfix", "edit": {"changes": {
                main: [{"range": span(1, 4, 17), "newText": "caller_after_fix"}]}}},
            {"title": "Resolve helper change", "kind": "refactor", "data": {"resolve": True}}]
    elif actions and method == "codeAction/resolve":
        result = packet["params"]
        result["edit"] = {
            "changeAnnotations": {"review": {"label": "Review call site", "needsConfirmation": True}},
            "documentChanges": [{"textDocument": {"uri": main, "version": None},
                                 "edits": [{"range": span(1, 4, 17), "newText": "caller_after_fix", "annotationId": "review"},
                                           {"range": span(2, 4, 16), "newText": "exclude_this_call"}]},
                                {"textDocument": {"uri": other, "version": None},
                                 "edits": [{"range": span(0, 3, 16), "newText": "exclude_this_file"}]}]}
    elif completion and method == "textDocument/hover":
        result = {"contents": {"kind": "markdown", "value": "Preview documentation"}}
    elif completion and method == "textDocument/signatureHelp":
        result = {"activeSignature": 1, "activeParameter": 0, "signatures": [
            {"label": "target_helper()"},
            {"label": "target_helper(value)", "parameters": [
                {"label": [14, 19], "documentation": "Preview argument"}]}]}
    elif completion and method == "textDocument/completion":
        result = [{"label": "Preview replacement", "kind": 3,
                   "textEdit": {"range": span(0, 3, 16), "newText": "arget_helper"}}]
    elif hierarchy and method in ("textDocument/prepareCallHierarchy", "textDocument/prepareTypeHierarchy"):
        result = [{"uri": main, "name": "main", "kind": 12, "range": span(0, 0, 11),
                   "selectionRange": span(0, 3, 7), "data": "root"}]
    elif hierarchy and method == "typeHierarchy/subtypes":
        result = [{"uri": other, "name": "target_helper", "kind": 23,
                   "range": span(0, 0, 21), "selectionRange": span(0, 3, 16)}]
    elif hierarchy and method == "typeHierarchy/supertypes":
        result = [{"uri": other, "name": "second_site", "kind": 23,
                   "range": span(1, 0, 19), "selectionRange": span(1, 3, 14)}]
    elif hierarchy and method == "callHierarchy/incomingCalls":
        result = [{"from": {"uri": other, "name": "target_helper", "kind": 12,
                            "range": span(0, 0, 21), "selectionRange": span(0, 3, 16)},
                   "fromRanges": [span(0, 3, 16), span(1, 3, 14)]}]
    elif hierarchy and method == "callHierarchy/outgoingCalls":
        result = []
    elif navigation and method == "textDocument/codeLens":
        result = [{"range": span(0, 0, 7), "command": {
            "title": "Show usages", "command": "editor.action.showReferences",
            "arguments": [main, {"line": 0, "character": 0}, [usage]]},
        }] if packet["params"]["textDocument"]["uri"].endswith("/src/main.rs") else []
    elif navigation and method == "textDocument/definition":
        result = declaration
    elif navigation and method == "textDocument/references":
        result = [declaration, usage] if packet["params"]["context"]["includeDeclaration"] else [usage]
    elif navigation and method in ("textDocument/implementation", "textDocument/typeDefinition"):
        result = pair
    elif method == "textDocument/definition":
        result = [{"targetUri": other, "targetRange": span(0, 0, 21), "targetSelectionRange": span(0, 3, 16)}]
        if Path("multiple").exists():
            result.append(declaration)
    elif method == "textDocument/references":
        result = [
            {"uri": other, "range": span(0, 3, 16)},
            {"uri": main, "range": span(2, 4, 16)},
            {"uri": main, "range": span(1, 4, 17)},
            {"uri": main, "range": span(1, 4, 17)},
        ]
    wire["send"](id=packet["id"], result=result)
