//! Read-only file comparison over the reviewed snapshot.
use super::*;

// Only the focused edit's summary is abbreviated. The diff itself must show
// every selected change, with the same limits as the full review.
fn fragment(text: &str) -> String {
    let head = &text[..text.floor_char_boundary(160)];
    let quoted = visible(&head.replace('\\', "\\\\").replace('"', "\\\""));
    let more = if text.len() > head.len() { "…" } else { "" };
    format!("\"{quoted}\"{more}")
}

impl RefactorPreview {
    fn file_label(&self, file: usize) -> Result<String, String> {
        let original = self.originals.get(file).ok_or(STALE)?;
        let relative = original.path.strip_prefix(&self.root).map_err(|_| STALE)?;
        let label = visible(&relative.to_string_lossy());
        if label.len() > 8192 {
            return Err(TOO_LARGE.into());
        }
        Ok(label)
    }

    pub(in crate::app) fn tab_info(
        &self,
        file: usize,
        edit: Option<usize>,
    ) -> Result<(String, Option<usize>), String> {
        let label = self.file_label(file)?;
        // groups() skips empty files but retains provider order. Neither the
        // source-sorted tree nor the checked subset can supply this index.
        let line = if let Some(index) = edit {
            let change = groups(&self.edit)
                .nth(file)
                .and_then(|items| items.get(index))
                .ok_or(STALE)?;
            Some(
                change["range"]["start"]["line"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .and_then(|n| n.checked_add(1))
                    .ok_or(STALE)?,
            )
        } else {
            None
        };
        Ok((label, line))
    }

    pub(in crate::app) fn file_diff(
        &self,
        app: &App,
        file: usize,
        edit: Option<usize>,
    ) -> Result<String, String> {
        self.check_context(app)?;
        let original = self.originals.get(file).ok_or(STALE)?;
        let flags = self.selected.get(file).ok_or(STALE)?;
        let changes = groups(&self.edit).nth(file).ok_or(STALE)?;
        if changes.len() != flags.len() {
            return Err(STALE.into());
        }
        let path = self.file_label(file)?;
        let count = flags.iter().filter(|&&on| on).count();
        let mut body = format!("{path} · {count}/{} selected\n", flags.len());
        if let Some(index) = edit {
            let change = changes.get(index).ok_or(STALE)?;
            // Provider offsets always refer to the unmodified document, even
            // when earlier edits change the line count or this edit is off.
            let raw = original
                .open
                .as_ref()
                .map_or(&original.disk, |(_, text)| text);
            let text = normalize(raw.strip_prefix('\u{feff}').unwrap_or(raw));
            let range = Offsets::new(&text).range(&change["range"]).ok_or(STALE)?;
            let before = fragment(text.get(range).ok_or(STALE)?);
            let proposed = fragment(&normalize(change["newText"].as_str().ok_or(STALE)?));
            let (position, _) = summary(change);
            let state = if flags[index] {
                "Selected"
            } else {
                "Not selected"
            };
            body.push_str(&format!("Edit #{} · {position} · {state}\n", index + 1));
            if let Some((label, required)) = self.annotations.get(&(file, index)) {
                if *required {
                    body.push_str("Confirmation required · ");
                }
                body.push_str(label);
                body.push('\n');
            }
            body.push_str(&format!("Before: {before}\nProposed: {proposed}\n"));
        }

        // Mask unrelated files without renumbering any provider indices. The
        // shared staging path uses the reviewed bytes, never a new disk read.
        let mut selection = self.selected.clone();
        for (index, flags) in selection.iter_mut().enumerate() {
            if index != file {
                flags.fill(false);
            }
        }
        let files = self.selected_files(app, &selection)?;
        if files.is_empty() {
            body.push_str(if count == 0 {
                "No edits selected for this file.\n"
            } else {
                "Selected edits make no text changes in this file.\n"
            });
        } else {
            body.push('\n');
            body.push_str(&diff(app, &files, &self.title)?);
        }
        if body.len() > REVIEW_BYTES || body.lines().count() > REVIEW_LINES {
            return Err(TOO_LARGE.into());
        }
        Ok(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(check: impl FnOnce(&mut App, &mut RefactorPreview, &Path)) {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let source = root.join("main.rs");
        let closed = root.join("文件.rs");
        std::fs::write(&source, "old\n").unwrap();
        std::fs::write(&closed, "\u{feff}abc\r\n🦀old\r\nxyz\r\n").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.open(source.clone(), Some((1, 1))).unwrap();
        let replace = |line: usize, col: usize, text: &str| {
            json!({"range":{
                "start":{"line":line,"character":col},
                "end":{"line":line,"character":col+3}
            },"newText":text})
        };
        let proposal = json!({"title":"Fix names","edit":{"documentChanges":[
            {"textDocument":{"uri":Url::from_file_path(&source).unwrap().as_str()},
             "edits":[replace(0,0,"different")]},
            {"textDocument":{"uri":Url::from_file_path(&closed).unwrap().as_str()},
             "edits":[replace(1,2,"名\t\u{202e}"),replace(0,0,"first\nsecond"),replace(2,0,"xyz")]}
        ]}});
        let (mut plan, _) = RefactorPreview::for_test(&app, proposal).unwrap();
        check(&mut app, &mut plan, &closed);
    }

    #[test]
    fn tab_info_follows_provider_order_even_if_earlier_lines_change_or_edits_are_off() {
        fixture(|app, plan, _| {
            assert_eq!(plan.tab_info(0, None).unwrap(), ("main.rs".into(), None));
            let mut next = plan.selected.clone();
            next[1][0] = false;
            plan.update_selection(app, next).unwrap();
            for (index, line) in [2, 1, 3].into_iter().enumerate() {
                assert_eq!(
                    plan.tab_info(1, Some(index)).unwrap(),
                    ("文件.rs".into(), Some(line))
                );
            }
            assert!(plan.tab_info(1, Some(3)).is_err());
            assert!(plan.tab_info(2, None).is_err());
        });
    }

    #[test]
    fn focused_fragment_uses_original_utf16_and_diff_shows_whole_selected_file() {
        fixture(|app, plan, closed| {
            let state = plan.selected.clone();
            // A preview must not reload an unopened file or publish a tab.
            std::fs::write(closed, "later disk content").unwrap();
            let body = plan.file_diff(app, 1, Some(0)).unwrap();
            assert!(body.contains("文件.rs · 3/3 selected"));
            assert!(body.contains("Edit #1 · Ln 2, Col 3 · Selected"));
            assert!(body.contains("Before: \"old\""));
            assert!(body.contains("Proposed: \"名\\t\\u{202e}\""));
            assert!(body.contains("--- 文件.rs\n+++ 文件.rs"));
            assert!(body.contains("+first\n+second\n+🦀名\\t\\u{202e}"));
            assert!(!body.contains(['\t', '\u{202e}', '\r', '\u{feff}']));
            assert!(!body.contains("main.rs") && !body.contains("different"));
            assert_eq!(plan.selected, state);
            assert_eq!(app.tabs.docs.len(), 1);
            assert!(!app.tabs.current().unwrap().dirty());
            assert_eq!(workspace::read(closed).unwrap(), "later disk content");
        });
    }

    #[test]
    fn excluded_edit_is_only_a_proposal_and_empty_diffs_have_explanations() {
        fixture(|app, plan, _| {
            let mut next = plan.selected.clone();
            next[1][0] = false;
            plan.update_selection(app, next.clone()).unwrap();
            let body = plan.file_diff(app, 1, Some(0)).unwrap();
            assert!(body.contains("Ln 2, Col 3 · Not selected"));
            assert!(body.contains("Proposed: \"名\\t\\u{202e}\""));
            assert!(body.contains("+first\n+second"));
            assert!(!body.contains("+🦀名"));
            next[1][1] = false;
            plan.update_selection(app, next.clone()).unwrap();
            let body = plan.file_diff(app, 1, None).unwrap();
            assert!(body.contains("Selected edits make no text changes"));
            assert!(!body.contains("@@"));
            next[1].fill(false);
            plan.update_selection(app, next).unwrap();
            assert!(
                plan.file_diff(app, 1, Some(1))
                    .unwrap()
                    .contains("No edits selected")
            );
            assert!(plan.can_apply()); // main.rs is still selected.
        });
    }

    #[test]
    fn rejects_stale_indices_and_open_document_and_bounds_unicode_fragments() {
        fixture(|app, plan, _| {
            assert!(plan.file_diff(app, usize::MAX, None).is_err());
            assert!(plan.file_diff(app, 1, Some(usize::MAX)).is_err());
            let (doc, editor) = app.active().unwrap();
            editor.replace_and_select(doc, 0..3, "changed".into(), 0..0);
            assert!(plan.file_diff(app, 0, None).is_err());
        });
        let text = format!("{}🦀", "x".repeat(159));
        assert_eq!(fragment(&text), format!("\"{}\"…", "x".repeat(159)));
        assert_eq!(fragment("\\t\t\""), "\"\\\\t\\t\\\"\"");
    }
}
