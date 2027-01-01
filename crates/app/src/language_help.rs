//! Read-only hover rows and explicit code actions with reviewed file changes.
use super::*;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const MAX_ROWS: usize = 128;

#[derive(Default)]
pub(super) struct Help {
    rows: Vec<Row>,
    selection: Option<Selection>,
}

struct Row {
    label: String,
    detail: String,
    action: Option<Value>,
}

struct Selection {
    token: u64,
    doc: u64,
    head: usize,
    anchor: usize,
    snapshot: Snapshot,
}

impl Help {
    pub(super) fn choices(&self, query: &str) -> Vec<Item> {
        let query = query.trim().to_lowercase();
        self.rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                if !query.is_empty()
                    && !row.label.to_lowercase().contains(&query)
                    && !row.detail.to_lowercase().contains(&query)
                {
                    return None;
                }
                let action = match &self.selection {
                    Some(s) => format!("applyCodeAction:{}:{index}", s.token),
                    None => "dismiss".into(),
                };
                Some(Item {
                    label: row.label.clone(),
                    detail: row.detail.clone(),
                    icon: if row.action.is_some() {
                        "command"
                    } else {
                        "symbol"
                    }
                    .into(),
                    depth: 0,
                    active: false,
                    action: Action::Cmd(action),
                })
            })
            .collect()
    }

    // Render strings only. In particular Markdown command links and HTML
    // from a language server never become interactive controls.
    fn lines(&mut self, text: &str, detail: &str) {
        let mut detail = detail;
        for line in text.lines().take(512) {
            let line = line.trim();
            if line.is_empty() || line.starts_with("```") || line == "---" {
                continue;
            }
            let mut label = String::new();
            let mut width = 0;
            for cluster in line.graphemes(true) {
                if self.rows.len() >= MAX_ROWS {
                    return;
                }
                if cluster.chars().any(char::is_control) || cluster.len() > 256 {
                    continue;
                }
                let cells = cluster.width();
                if width + cells > 48 || label.len() >= 512 {
                    self.rows.push(Row {
                        label,
                        detail: detail.into(),
                        action: None,
                    });
                    label = String::new();
                    width = 0;
                    detail = "";
                }
                width += cells;
                label.push_str(cluster);
            }
            if !label.is_empty() && self.rows.len() < MAX_ROWS {
                self.rows.push(Row {
                    label,
                    detail: detail.into(),
                    action: None,
                });
                detail = "";
            }
        }
    }

    fn markup(&mut self, value: &Value, detail: &str) {
        if let Some(text) = value.as_str().or_else(|| value["value"].as_str()) {
            self.lines(text, detail);
        }
    }

    fn hover(&mut self, value: &Value) {
        let contents = &value["contents"];
        let items = contents
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(contents));
        for item in items.iter().take(MAX_ROWS) {
            let language = item["language"]
                .as_str()
                .filter(|s| s.len() <= 16)
                .unwrap_or_default();
            self.markup(item, language);
        }
    }
}

pub(super) fn supported_edit(edit: &Value) -> bool {
    let plain = |edits: &Value, annotated: bool| {
        edits.as_array().is_some_and(|list| {
            list.iter().all(|e| {
                e["range"].is_object()
                    && e["newText"].is_string()
                    && (annotated || e.get("annotationId").is_none())
                    && e["insertTextFormat"].is_null()
                    && e["snippet"].is_null()
            })
        })
    };
    match (
        edit.get("changes").filter(|v| !v.is_null()),
        edit.get("documentChanges").filter(|v| !v.is_null()),
    ) {
        (Some(Value::Object(map)), None) => {
            !map.is_empty() && map.values().all(|list| plain(list, false))
        }
        (None, Some(Value::Array(files))) => {
            !files.is_empty()
                && annotation_summary(edit).is_some()
                && files.iter().all(|file| {
                    if file.get("kind").is_some() {
                        return resource_edit::supported_operation(file);
                    }
                    file.get("annotationId").is_none()
                        && file["textDocument"]["uri"].is_string()
                        && plain(&file["edits"], true)
                })
        }
        _ => false,
    }
}

pub(super) fn eligible(action: &Value, allow_resolve: bool) -> bool {
    action["title"].as_str().is_some_and(|title| {
        !title.trim().is_empty() && title.len() <= 1024 && !title.chars().any(char::is_control)
    }) && action["disabled"].is_null()
        && action["command"].is_null()
        && (supported_edit(&action["edit"])
            || allow_resolve && action["edit"].is_null() && !action["data"].is_null())
}

fn actions(value: Value) -> Vec<Row> {
    let Value::Array(items) = value else {
        return vec![];
    };
    let mut rows: Vec<_> = items
        .into_iter()
        .filter(|item| eligible(item, true))
        .take(MAX_ROWS)
        .map(|item| {
            let detail = if item["edit"]["documentChanges"]
                .as_array()
                .is_some_and(|entries| entries.iter().any(|e| e.get("kind").is_some()))
            {
                "File operations · Review"
            } else if item["isPreferred"] == true {
                "Preferred"
            } else if item["kind"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("quickfix"))
            {
                "Quick fix"
            } else if item["kind"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("refactor"))
            {
                "Refactor"
            } else {
                "Text edit"
            };
            Row {
                label: item["title"].as_str().unwrap().to_owned(),
                detail: detail.into(),
                action: Some(item),
            }
        })
        .collect();
    rows.sort_by_key(|row| {
        row.action
            .as_ref()
            .is_none_or(|item| item["isPreferred"] != true)
    });
    rows
}

// Annotated edits are legal only in documentChanges. Capture the meaning of
// every referenced annotation before passing plain TextEdits to the patcher.
#[derive(Default)]
pub(super) struct Annotations {
    required: bool,
    pub(super) details: String,
}

pub(super) fn annotation_summary(edit: &Value) -> Option<Annotations> {
    let mut summary = Annotations::default();
    let mut seen = HashSet::new();
    let Some(files) = edit["documentChanges"].as_array() else {
        return Some(summary);
    };
    for file in files {
        let entries = if file.get("kind").is_some() {
            std::slice::from_ref(file)
        } else {
            file["edits"].as_array()?.as_slice()
        };
        for change in entries {
            let Some(id) = change.get("annotationId") else {
                continue;
            };
            let id = id.as_str()?;
            if !seen.insert(id) {
                continue;
            }
            let note = edit.get("changeAnnotations")?.get(id)?;
            let label = note["label"].as_str()?;
            if label.trim().is_empty() || label.len() > 1024 || label.chars().any(char::is_control)
            {
                return None;
            }
            let required = match note.get("needsConfirmation") {
                Some(value) => value.as_bool()?,
                None => false,
            };
            summary.required |= required;
            summary.details.push_str(if required {
                "Confirmation required · "
            } else {
                "Change · "
            });
            summary.details.push_str(&refactor_preview::visible(label));
            if let Some(description) = note.get("description") {
                let description = description.as_str()?;
                if description.len() > 4096 {
                    return None;
                }
                summary.details.push_str(" — ");
                summary
                    .details
                    .push_str(&refactor_preview::visible(description));
            }
            summary.details.push('\n');
            if summary.details.len() > 16384 {
                return None;
            }
        }
    }
    Some(summary)
}

fn apply_action(
    app: &mut App,
    snapshot: Snapshot,
    mut action: Value,
    preview: bool,
) -> Result<(), String> {
    if !eligible(&action, false) {
        return Err("Unsupported or disabled code action".into());
    }
    let title = action["title"].as_str().unwrap().to_owned();
    apply_edit(
        app,
        snapshot,
        action["edit"].take(),
        Change::Action { title, preview },
    )
}

pub(super) fn apply_rename(app: &mut App, snapshot: Snapshot, edit: Value) -> Result<(), String> {
    if !supported_edit(&edit) {
        return Err("Rename contains unsupported edits or invalid annotations".into());
    }
    apply_edit(app, snapshot, edit, Change::Rename)
}

pub(super) fn has_resources(edit: &Value) -> bool {
    edit["documentChanges"]
        .as_array()
        .is_some_and(|items| items.iter().any(|entry| entry.get("kind").is_some()))
}

fn server_title(label: Option<&str>) -> String {
    let mut title = String::from("Language Server Edit");
    if let Some(label) = label.map(str::trim).filter(|s| !s.is_empty()) {
        // Bound the input to the escaper as well as the displayed result.
        let head = &label[..label.floor_char_boundary(512)];
        let safe = refactor_preview::visible(head);
        let end = safe.floor_char_boundary(512);
        title.push_str(" · ");
        title.push_str(&safe[..end]);
        if head.len() != label.len() || end != safe.len() {
            title.push('…');
        }
    }
    title
}

// Server-initiated edits have no direct-apply path, even when the payload
// contains just one ordinary, unannotated text replacement.
pub(in crate::app::services) fn review_workspace_edit(
    app: &mut App,
    session: u64,
    label: Option<String>,
    edit: Value,
) -> Result<(), String> {
    if app.review.is_some() {
        return Err("Another review is already open".into());
    }
    if !supported_edit(&edit)
        || edit.get("command").is_some()
        || edit
            .get("changeAnnotations")
            .is_some_and(|notes| !notes.is_object())
    {
        return Err("Unsupported workspace edit or invalid change annotations".into());
    }
    let title = server_title(label.as_deref());
    let snapshot = Snapshot::capture_for(app, String::new(), Some(session));
    let notes = annotation_summary(&edit).ok_or("Invalid change annotation")?;
    if has_resources(&edit) {
        return ResourceReview::present(app, snapshot, edit, &title, notes.details);
    }
    let (plan, body) = RefactorPreview::prepare(app, snapshot, &title, edit)?;
    let mut plan = plan.with_notes(notes.details);
    let body = plan.server_summary(body);
    app.review(
        Review::Refactor(Box::new(plan)),
        "Apply Workspace Changes",
        body,
    );
    Ok(())
}

enum Change {
    Rename,
    Action { title: String, preview: bool },
}

fn apply_edit(
    app: &mut App,
    snapshot: Snapshot,
    mut edit: Value,
    change: Change,
) -> Result<(), String> {
    let notes = annotation_summary(&edit).ok_or("Invalid change annotation")?;
    if has_resources(&edit) {
        let title = match change {
            Change::Rename => format!("Rename to {}", snapshot.name),
            Change::Action { title, .. } => title,
        };
        return ResourceReview::present(app, snapshot, edit, &title, notes.details);
    }
    let preview = match &change {
        Change::Rename => snapshot.preview,
        Change::Action { preview, .. } => *preview,
    };
    if preview || notes.required {
        let (title, confirm) = match change {
            Change::Rename => (format!("Rename to {}", snapshot.name), "Apply Rename"),
            Change::Action { title, .. } => (title, "Apply Code Action"),
        };
        let (plan, body) = RefactorPreview::prepare(app, snapshot, &title, edit)?;
        let body = if notes.details.is_empty() {
            body
        } else {
            format!("{}\n{body}", notes.details)
        };
        let plan = plan.with_notes(notes.details);
        app.review(Review::Refactor(Box::new(plan)), confirm, body);
        return Ok(());
    }
    if let Some(files) = edit
        .get_mut("documentChanges")
        .and_then(Value::as_array_mut)
    {
        for file in files {
            for change in file["edits"].as_array_mut().ok_or("Missing edit list")? {
                change
                    .as_object_mut()
                    .ok_or("Invalid text edit")?
                    .remove("annotationId");
            }
        }
    }
    let files = stage(app, &snapshot, &edit)?;
    let count = files.len();
    let status = match change {
        Change::Rename => {
            let edits = files.iter().map(|file| file.patch.count).sum::<usize>();
            format!(
                "Renamed to {} · {edits} edits in {count} files · Unsaved",
                snapshot.name
            )
        }
        Change::Action { title, .. } => format!("{title} · {count} files · Unsaved"),
    };
    apply(app, files);
    app.edited();
    app.status(status);
    Ok(())
}

impl App {
    pub(crate) fn language_help(&mut self, cmd: &str) -> Result<(), String> {
        if self.diff_open() {
            return Err("Open an editable source file first".into());
        }
        let request = match cmd {
            "hover" => Request::Hover,
            "codeActions" => Request::CodeActions(Snapshot::capture(self, String::new())),
            _ => {
                let preview = cmd.starts_with("previewCodeAction:");
                let (token, index) = cmd
                    .strip_prefix("applyCodeAction:")
                    .or_else(|| cmd.strip_prefix("previewCodeAction:"))
                    .and_then(|s| s.split_once(':'))
                    .ok_or("Unknown language command")?;
                let token = token.parse::<u64>().map_err(|_| "Invalid action token")?;
                let index = index.parse::<usize>().map_err(|_| "Invalid action index")?;
                let stale = "Code action expired. Request actions again.";
                let help = &mut self.services.symbols.help;
                let selection = help
                    .selection
                    .as_ref()
                    .filter(|s| s.token == token && token == self.services.serial)
                    .ok_or(stale)?;
                let d = self
                    .tabs
                    .current()
                    .filter(|d| d.id == selection.doc)
                    .ok_or(stale)?;
                let (revision, path, _) = selection.snapshot.open.get(&d.id).ok_or(stale)?;
                let ed = self.editors.get(&d.id).ok_or(stale)?;
                if d.revision != *revision
                    || d.path.as_ref() != Some(path)
                    || ed.head != selection.head
                    || ed.anchor != selection.anchor
                {
                    return Err(stale.into());
                }
                let action = help
                    .rows
                    .get_mut(index)
                    .and_then(|row| row.action.take())
                    .ok_or(stale)?;
                let snapshot = help.selection.take().unwrap().snapshot;
                help.rows.clear();
                if !action["edit"].is_null() {
                    return apply_action(self, snapshot, action, preview);
                }
                Request::ResolveAction(snapshot, action, preview)
            }
        };
        self.services.symbols.help = Help::default();
        self.send_request(request, false)
    }
}

pub(super) fn receive(
    app: &mut App,
    request: Request,
    value: Value,
) -> Result<Option<&'static str>, String> {
    let mut help = Help::default();
    let (mode, missing) = match request {
        Request::Hover => {
            help.hover(&value);
            ("hover", "No hover information here")
        }
        Request::CodeActions(snapshot) => {
            let doc = app.tabs.current().ok_or("Missing document")?;
            let editor = &app.editors[&doc.id];
            help.selection = Some(Selection {
                token: app.services.serial,
                doc: doc.id,
                head: editor.head,
                anchor: editor.anchor,
                snapshot,
            });
            help.rows = actions(value);
            ("codeActions", "No supported code actions here")
        }
        Request::ResolveAction(snapshot, original, preview) => {
            if original["title"] != value["title"] {
                return Err("The resolved action changed its title".into());
            }
            apply_action(app, snapshot, value, preview)?;
            return Ok(None);
        }
        _ => return Err("Unexpected language help response".into()),
    };
    if help.rows.is_empty() {
        return Err(missing.into());
    }
    app.status(if mode == "codeActions" {
        "Enter to apply · Shift+Enter to preview · Files remain unsaved"
    } else {
        "Type to filter · Esc to close"
    });
    app.services.symbols.help = help;
    Ok(Some(mode))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server_fixture(check: impl FnOnce(&mut App, &Path, &str)) {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let path = root.join("main.rs");
        std::fs::write(&path, "old old\n").unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, &root);
        app.open(path.clone(), None).unwrap();
        let doc = app.tabs.current().unwrap();
        app.services
            .servers
            .insert("rust".into(), controlled(&root, 42));
        app.services.tracked.insert(
            doc.id,
            Synced {
                language: "rust".into(),
                path: path.clone(),
                revision: doc.revision,
                version: 7,
                semantic: Default::default(),
                inlays: Default::default(),
                lenses: Default::default(),
                outline: Default::default(),
            },
        );
        let uri = Url::from_file_path(&path).unwrap();
        check(&mut app, &root, uri.as_str());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "old old\n");
        assert_eq!(app.tabs.current().unwrap().text, "old old\n");
    }

    fn server_text(column: usize) -> Value {
        json!({"range":{"start":{"line":0,"character":column},
                        "end":{"line":0,"character":column+3}},"newText":"new"})
    }

    #[test]
    fn plain_server_changes_always_wait_for_review_and_cannot_replace_another_review() {
        server_fixture(|app, _, uri| {
            let edit = json!({"changes":{(uri):[server_text(0)]}});
            review_workspace_edit(app, 42, None, edit.clone()).unwrap();
            let id = app.review_id;
            let Some(Review::Refactor(plan)) = &app.review else {
                panic!()
            };
            assert!(plan.can_apply() && plan.all_selected());
            assert_eq!(app.choice, 0);
            assert!(
                app.ui
                    .review
                    .get_untracked()
                    .starts_with("Language Server Edit\n")
            );
            assert_eq!(
                app.ui.choices.with_untracked(|rows| rows[1].label.clone()),
                "Apply Workspace Changes"
            );
            assert!(review_workspace_edit(app, 42, Some("Interloper".into()), edit).is_err());
            assert_eq!(app.review_id, id);
            app.act(Action::Review(id, false)).unwrap();
            assert!(app.review.is_none());
        });
    }

    #[test]
    fn versioned_server_annotations_keep_the_origin_visible_and_track_partial_selection() {
        server_fixture(|app, _, uri| {
            let mut required = server_text(4);
            required["annotationId"] = json!("confirm");
            let mut edit = json!({"documentChanges":[{
                "textDocument":{"uri":uri,"version":6},
                "edits":[server_text(0),required]}],
                "changeAnnotations":{"confirm":{"label":"Second","needsConfirmation":true}}});
            assert!(review_workspace_edit(app, 42, None, edit.clone()).is_err());
            assert!(app.review.is_none());
            edit["documentChanges"][0]["textDocument"]["version"] = json!(7);
            let label = format!("From\nserver\u{202e}{}", "🦀".repeat(200));
            review_workspace_edit(app, 42, Some(label), edit).unwrap();
            let Some(Review::Refactor(plan)) = &app.review else {
                panic!()
            };
            assert!(plan.can_apply() && !plan.all_selected());
            let body = app.ui.review.get_untracked();
            let title = body.lines().next().unwrap();
            assert!(title.starts_with("Language Server Edit · From\\u{a}server\\u{202e}"));
            assert!(title.len() < 600 && title.ends_with('…'));
            assert!(body.contains("Confirmation required · Second"));
            assert!(body.contains("+new old"));
            app.act(Action::ReviewEdit(app.review_id, 0)).unwrap();
            let Some(Review::Refactor(plan)) = &app.review else {
                panic!()
            };
            assert!(plan.can_apply() && plan.all_selected());
            let selected = app.ui.review.get_untracked();
            assert_eq!(selected.lines().next(), Some(title));
            assert!(selected.contains("+new new"));
        });
    }

    #[test]
    fn resource_requests_use_the_same_approval_label_and_keep_the_files_untouched() {
        server_fixture(|app, root, _| {
            let file = root.join("proposed.rs");
            let uri = Url::from_file_path(&file).unwrap();
            let edit = json!({
                "documentChanges":[{"kind":"create","uri":uri.as_str(),"annotationId":"add"}],
                "changeAnnotations":{"add":{"label":"New module","needsConfirmation":true}}
            });
            review_workspace_edit(app, 42, Some("Generate".into()), edit).unwrap();
            let Some(Review::Resources(plan)) = &app.review else {
                panic!()
            };
            assert!(!plan.all_selected() && !plan.can_apply());
            assert!(
                app.ui
                    .review
                    .get_untracked()
                    .starts_with("Language Server Edit · Generate\n")
            );
            assert_eq!(
                app.ui.choices.with_untracked(|rows| rows[1].label.clone()),
                "Apply Workspace Changes"
            );
            app.act(Action::ReviewEdit(app.review_id, 0)).unwrap();
            let Some(Review::Resources(plan)) = &app.review else {
                panic!()
            };
            assert!(plan.all_selected() && plan.can_apply());
            assert!(!file.exists());
            app.act(Action::Review(app.review_id, false)).unwrap();
            assert!(!file.exists());
        });
    }

    #[test]
    fn invalid_and_ineffective_server_edits_do_not_publish_a_review() {
        server_fixture(|app, _, uri| {
            let mut annotated = server_text(0);
            annotated["annotationId"] = json!("missing");
            let mut noop = server_text(0);
            noop["newText"] = json!("old");
            for invalid in [
                json!({"changes":{(uri):[noop]}}),
                json!({"changes":{(uri):[server_text(0)]},"documentChanges":[]}),
                json!({"documentChanges":[{"textDocument":{"uri":uri},"edits":[annotated]}]}),
                json!({"changes":{(uri):[server_text(0)]},"command":"unsupported"}),
                json!({"documentChanges":[{"kind":"delete","uri":uri,"options":{"recursive":true}}]}),
                json!({"documentChanges":[{"kind":"create","uri":"https://example.invalid/remote"}]}),
            ] {
                assert!(review_workspace_edit(app, 42, None, invalid).is_err());
                assert!(app.review.is_none());
            }
        });
    }

    #[test]
    fn hover_handles_legacy_marked_strings_and_inert_markdown() {
        let mut h = Help::default();
        h.hover(&json!({"contents":["API",{"language":"rust","value":"fn add()"}, "[open](command:unsafe)"]}));
        assert_eq!(h.rows.len(), 3);
        assert_eq!(h.rows[1].detail, "rust");
        assert!(matches!(&h.choices("COMMAND")[0].action,Action::Cmd(cmd) if cmd=="dismiss"));
        h.hover(
            &json!({"contents":{"kind":"markdown","value":"```rust\nfn sum()\n```\n---\n说明"}}),
        );
        assert_eq!(h.rows[3].label, "fn sum()");
        assert_eq!(h.rows[4].label, "说明");
        h.hover(&json!({"contents":"x\n".repeat(1000)}));
        assert_eq!(h.rows.len(), MAX_ROWS);
    }

    #[test]
    fn shared_signature_preserves_multiline_labels_and_utf16_parameter_docs() {
        let result = json!({"activeSignature":1,"activeParameter":0,"signatures":[
            {"label":"other()"},
            {"label":"f(😀, 变量)\n-> X","activeParameter":1,"parameters":[{"label":"😀"},{"label":[6,8],"documentation":{"kind":"plaintext","value":"第二项"}}],"documentation":"Function docs"}
        ]});
        let sig = signature_content::signature(&result, None).unwrap();
        assert_eq!(sig.label, "f(😀, 变量)\n-> X");
        assert_eq!(sig.title, "Signature · 2/2");
        assert_eq!(sig.parameter.as_deref(), Some("变量"));
        assert_eq!(sig.docs, ["第二项", "Function docs"]);
    }
    #[test]
    fn resource_actions_require_supported_shapes_and_commands_stay_disabled() {
        let edit = json!({"changes":{"file:///C:/demo":[{"newText":"foo","range":{}}]}});
        let rows = actions(json!([
            {"title":"Run","command":"launch"},
            {"title":"Edit then run","edit":edit,"command":{"command":"launch"}},
            {"title":"Unavailable","disabled":{"reason":"no"},"edit":edit},
            {"title":"Remove","edit":{"documentChanges":[{"kind":"delete","uri":"file:///C:/demo"}]}},
            {"title":"Recursive","edit":{"documentChanges":[{"kind":"delete","uri":"file:///C:/demo","options":{"recursive":true}}]}},
            {"title":"Overwrite","edit":{"documentChanges":[{"kind":"create","uri":"file:///C:/demo","options":{"overwrite":true}}]}},
            {"title":"Resolve","data":{"fix":1}},
            {"title":"Text","edit":edit,"isPreferred":true}
        ]));
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].label, "Text");
        assert_eq!(rows[1].label, "Remove");
        assert_eq!(rows[2].label, "Resolve");
        assert!(!eligible(rows[2].action.as_ref().unwrap(), false));
        assert!(!eligible(
            &json!({"title":"Resolve","edit":edit,"command":{"command":"launch"}}),
            false
        ));
    }

    #[test]
    fn refactor_preview_stays_bound_to_filtered_edits_and_requires_explicit_approval() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let path = root.join("main.rs");
        std::fs::write(&path, "fn old() {}\n").unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, &root);
        app.open(path.clone(), Some((1, 4))).unwrap();
        let uri = Url::from_file_path(&path).unwrap();
        let action = |name: &str| {
            json!({"title":name,"edit":{"documentChanges":[{"textDocument":{"uri":uri.as_str(),"version":null},"edits":[
                {"range":{"start":{"line":0,"character":3},"end":{"line":0,"character":6}},"newText":name}
            ]}]}})
        };
        let request = Request::CodeActions(Snapshot::capture(&app, String::new()));
        app.symbol_reply(request, json!([action("first"), action("second")]))
            .unwrap();
        app.act(Action::Filter("second".into())).unwrap();
        let (preview, _) = app
            .ui
            .choices
            .with_untracked(|items| ui::refactor_preview(&items[0]).unwrap());
        app.act(Action::Cmd(preview)).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), "review");
        assert!(app.ui.review.get_untracked().contains("+fn second()"));
        assert_eq!(app.tabs.current().unwrap().text, "fn old() {}\n");
        let old = app.review_id;
        app.act(Action::Review(old, false)).unwrap();
        assert!(!app.tabs.current().unwrap().dirty());
        let mut marked = action("fixed");
        marked["edit"]["documentChanges"][0]["edits"][0]["annotationId"] = json!("site");
        assert!(!eligible(&marked, false));
        marked["edit"]["changeAnnotations"] =
            json!({"site":{"label":"Review change","needsConfirmation":"yes"}});
        assert!(!eligible(&marked, false));
        marked["edit"]["changeAnnotations"]["site"]["needsConfirmation"] = json!(true);
        let request = Request::ResolveAction(
            Snapshot::capture(&app, String::new()),
            json!({"title":"fixed","data":42}),
            false,
        );
        app.symbol_reply(request, marked).unwrap();
        assert!(
            app.ui
                .review
                .get_untracked()
                .contains("Confirmation required · Review change")
        );
        assert_eq!(app.choice, 0);
        app.act(Action::Review(old, true)).unwrap();
        assert!(!app.tabs.current().unwrap().dirty());
        assert!(app.act(Action::Review(app.review_id, true)).is_err());
        assert!(!app.tabs.current().unwrap().dirty());
        assert!(app.ui.review.get_untracked().contains("No edits selected"));
        app.act(Action::ReviewEdit(app.review_id, 2)).unwrap();
        app.act(Action::Review(app.review_id, true)).unwrap();
        assert_eq!(app.tabs.current().unwrap().text, "fn fixed() {}\n");
        assert_eq!(std::fs::read_to_string(path).unwrap(), "fn old() {}\n");
        app.cmd("undo").unwrap();
        assert!(!app.tabs.current().unwrap().dirty());
    }

    #[test]
    fn action_filter_keeps_indices_and_snapshot_checked_edits_are_undoable() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let file = root.join("lib.rs");
        std::fs::write(&file, "😀abc").unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, &root);
        app.open(file.clone(), Some((1, 3))).unwrap();
        let action = |name: &str| {
            json!({"title":name,"edit":{"documentChanges":[{
                "textDocument":{"uri":Url::from_file_path(&file).unwrap().as_str(),"version":null},
                "edits":[{"range":{"start":{"line":0,"character":2},"end":{"line":0,"character":5}},"newText":name}]
            }]}})
        };
        let request = Request::CodeActions(Snapshot::capture(&app, String::new()));
        app.symbol_reply(request, json!([action("first"), action("second")]))
            .unwrap();
        app.act(Action::Filter("SECOND".into())).unwrap();
        assert_eq!(app.ui.choices.with_untracked(Vec::len), 1);
        app.cmd("choose").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, "😀second");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "😀abc");
        app.cmd("undo").unwrap();
        assert!(!app.tabs.current().unwrap().dirty());
        let request = Request::CodeActions(Snapshot::capture(&app, String::new()));
        app.symbol_reply(request, json!([action("late")])).unwrap();
        let (doc, ed) = app.active().unwrap();
        ed.insert(doc, "x");
        ed.undo(doc);
        assert!(app.cmd("choose").is_err());
        assert_eq!(app.tabs.current().unwrap().text, "😀abc");
    }
}
