//! File-operation participants all see the same pre-operation workspace.
//! Keep their edits independent until the entire transaction can be verified.
use super::*;
use crate::app::resource_buffers::{BufferEdit, BufferGroup};
use refactor_preview as preview;
use workspace::ops::{Kind, Operation as FileOp};

pub(in crate::app) struct Capture {
    root: PathBuf,
    snapshot: Snapshot,
}

impl Capture {
    pub(in crate::app) fn new(app: &App, session: u64) -> Self {
        Self {
            root: app.root.clone(),
            snapshot: Snapshot::capture_for(app, String::new(), Some(session)),
        }
    }
}

fn destination(ops: &[FileOp], path: &Path) -> Result<PathBuf, String> {
    let mut moved = None;
    for op in ops {
        if op.target.as_ref().is_some_and(|to| path.starts_with(to)) {
            return Err("Participant edit overlaps a file operation destination".into());
        }
        if let Some(from) = &op.source
            && path.starts_with(from)
        {
            if op.kind != Kind::Move || op.directory || from != path || moved.is_some() {
                return Err(format!("Conflicting participant edit: {}", path.display()));
            }
            moved = Some(op.target.as_deref().ok_or("Missing move destination")?);
        }
    }
    Ok(moved.unwrap_or(path).to_owned())
}

fn buffer(app: &App, ops: &[FileOp], file: Staged) -> Result<BufferEdit, String> {
    let Staged { path, raw, patch } = file;
    let after = destination(ops, &path)?;
    let (old, disk) = if let Some(raw) = raw {
        let doc = Tabs::default().preview(path.clone(), raw.clone());
        (doc.text, raw)
    } else {
        let doc = app
            .tabs
            .docs
            .iter()
            .find(|d| d.path.as_ref() == Some(&path))
            .ok_or("Missing participant target")?;
        (doc.text.clone(), doc.original())
    };
    let mut new = old.clone();
    new.replace_range(patch.range, &patch.text);
    Ok(BufferEdit {
        before: Some(path),
        after,
        disk,
        old,
        new,
    })
}

fn empty(answer: &Value) -> bool {
    answer.is_null()
        || answer.as_object().is_some_and(|obj| {
            obj.iter().all(|(key, value)| match key.as_str() {
                "changes" => value.is_null() || value.as_object().is_some_and(|v| v.is_empty()),
                "documentChanges" => {
                    value.is_null() || value.as_array().is_some_and(|v| v.is_empty())
                }
                "changeAnnotations" => true,
                _ => false,
            })
        })
}

pub(in crate::app) fn prepare(
    app: &App,
    ops: &[FileOp],
    base: Option<&BufferGroup>,
    answers: &[(Capture, Value)],
) -> Result<(BufferGroup, String), String> {
    let mut group = base.cloned().unwrap_or_default();
    let mut body = String::new();
    let mut remaining = preview::INPUT_BYTES;
    for (capture, answer) in answers {
        if empty(answer) {
            continue;
        }
        let snapshot = &capture.snapshot;
        if capture.root != app.root || snapshot.source(app).is_none() {
            return Err("File operation participant is no longer active".into());
        }
        if help::has_resources(answer) || !help::supported_edit(answer) {
            return Err("File operation participants may only return text edits".into());
        }
        let notes = help::annotation_summary(answer).ok_or("Invalid participant annotation")?;
        let mut edit = answer.clone();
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
        let files = match preview::checked(app, snapshot, &edit) {
            Ok((files, _)) => files,
            Err(e) if e == "No text changes" => continue,
            Err(e) => return Err(e),
        };
        if group.0.len() + files.len() > preview::MAX_FILES {
            return Err(preview::TOO_LARGE.into());
        }
        let session = snapshot.sender.ok_or("Missing participant session")?;
        let title = format!("Language server {session} · Additional text changes");
        body.push_str(&preview::diff(app, &files, &title)?);
        body.push_str(&notes.details);
        for file in files {
            let edit = buffer(app, ops, file)?;
            remaining = remaining
                .checked_sub(edit.disk.len() + edit.new.len())
                .ok_or(preview::TOO_LARGE)?;
            if let Some(path) = &edit.before
                && path != &edit.after
            {
                let display = |p: &Path| {
                    preview::visible(&p.strip_prefix(&app.root).unwrap_or(p).to_string_lossy())
                };
                body.push_str(&format!(
                    "Move · {} → {}\n",
                    display(path),
                    display(&edit.after)
                ));
            }
            group.0.push(edit);
        }
        if body.len() > preview::REVIEW_BYTES || body.lines().count() > preview::REVIEW_LINES {
            return Err(preview::TOO_LARGE.into());
        }
    }
    // This also rejects aliases and duplicate paths across servers and the
    // original operation. No server may overwrite another server's changes.
    group.validate(app, false)?;
    Ok((group, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(check: impl FnOnce(&mut App, &Path)) {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let path = root.join("main.rs");
        std::fs::write(&path, "old\n").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.open(path.clone(), None).unwrap();
        app.services
            .servers
            .insert("rust".into(), controlled(&root, 42));
        let doc = app.tabs.current().unwrap();
        app.services.tracked.insert(
            doc.id,
            Synced {
                path: path.clone(),
                revision: doc.revision,
                version: 1,
                language: "rust".into(),
                semantic: Default::default(),
                inlays: Default::default(),
                lenses: Default::default(),
                outline: Default::default(),
            },
        );
        check(&mut app, &path);
    }

    fn edit(path: &Path, text: &str) -> Value {
        json!({"documentChanges":[{
            "textDocument":{"uri":Url::from_file_path(path).unwrap().as_str(),"version":null},
            "edits":[{"range":{"start":{"line":0,"character":0},
                               "end":{"line":0,"character":3}},"newText":text}]
        }]})
    }

    #[test]
    fn preview_tracks_moves_annotations_and_versions_without_opening_closed_files() {
        fixture(|app, path| {
            let other = app.root.join("other.rs");
            std::fs::write(&other, "\u{feff}old\r\n").unwrap();
            let ops = [FileOp::prepare(&app.root, Kind::Move, Some(path), "moved.rs").unwrap()];
            let mut first = edit(path, "new");
            first["documentChanges"][0]["edits"][0]["annotationId"] = json!("a");
            first["changeAnnotations"] =
                json!({"a":{"label":"Update imports","needsConfirmation":true}});
            let answers = [
                (Capture::new(app, 42), first),
                (Capture::new(app, 42), edit(&other, "two")),
            ];
            let (group, body) = prepare(app, &ops, None, &answers).unwrap();
            assert_eq!(group.0.len(), 2);
            assert_eq!(group.0[0].before.as_deref(), Some(path));
            assert_eq!(group.0[0].after, app.root.join("moved.rs"));
            assert_eq!(group.0[1].disk, "\u{feff}old\r\n");
            assert_eq!(group.0[1].new, "two\n");
            assert!(body.contains("-old") && body.contains("+new") && body.contains("moved.rs"));
            assert!(body.contains("Confirmation required · Update imports"));
            assert_eq!(app.tabs.docs.len(), 1);
            assert_eq!(app.tabs.current().unwrap().text, "old\n");
            assert!(!app.root.join("moved.rs").exists());
            let id = app.tabs.current().unwrap().id;
            app.services.tracked.get_mut(&id).unwrap().version += 1;
            assert!(prepare(app, &ops, None, &answers).is_err());
        });
    }

    #[test]
    fn empty_answers_preserve_base_and_conflicting_or_invalid_answers_fail_as_a_unit() {
        fixture(|app, path| {
            let answer = [(Capture::new(app, 42), edit(path, "new"))];
            let (base, _) = prepare(app, &[], None, &answer).unwrap();
            let no_changes = [
                (Capture::new(app, 42), Value::Null),
                (Capture::new(app, 42), json!({"changes":{}})),
                (Capture::new(app, 42), edit(path, "old")),
            ];
            let result = prepare(app, &[], Some(&base), &no_changes).unwrap();
            assert_eq!(result.0, base);
            assert!(result.1.is_empty());
            assert!(prepare(app, &[], Some(&base), &answer).is_err());
            let trash = [FileOp::prepare(&app.root, Kind::Trash, Some(path), "").unwrap()];
            assert!(prepare(app, &trash, None, &answer).is_err());
            let mut invalid = edit(path, "new");
            invalid["documentChanges"][0]["edits"][0]["range"]["end"]["character"] = json!(99);
            let mut stale = edit(path, "new");
            stale["documentChanges"][0]["textDocument"]["version"] = json!(0);
            let nested = json!({"documentChanges":[{"kind":"delete","uri":Url::from_file_path(path).unwrap().as_str()}]});
            for bad in [invalid, stale, nested] {
                assert!(prepare(app, &[], None, &[(Capture::new(app, 42), bad)]).is_err());
            }
        });
    }
}
