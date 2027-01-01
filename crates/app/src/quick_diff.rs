//! Compare each visible buffer with the stage-zero snapshot of its own path.
//! At most one pending diff per visible document, even during fast typing.
use super::*;
use crate::{git, viewport::ChangeSpan};
use similar::{DiffTag, TextDiff};
use std::time::Duration;

#[derive(Default)]
pub(super) struct QuickDiff {
    epoch: u64,
    cache: HashMap<u64, Entry>,
    next: u64,
}

struct Entry {
    path: PathBuf,
    revision: u64,
    job: u64,
    busy: bool,
    base: Option<Arc<str>>,
    marks: Arc<Vec<ChangeSpan>>,
}

pub(super) struct ResultSet {
    epoch: u64,
    id: u64,
    job: u64,
    base: Option<Arc<str>>,
    marks: Vec<ChangeSpan>,
}

fn diff(base: &str, text: &str) -> Vec<ChangeSpan> {
    if base == text || base.lines().chain(text.lines()).take(200_001).count() > 200_000 {
        return vec![];
    }
    let last = text.bytes().filter(|&ch| ch == b'\n').count() + 1;
    TextDiff::configure()
        .timeout(Duration::from_millis(250))
        .diff_lines(base, text)
        .ops()
        .iter()
        .filter_map(|op| {
            let range = op.new_range();
            let start = (range.start + 1).min(last);
            let style = match op.tag() {
                DiffTag::Equal => return None,
                DiffTag::Insert => "added",
                DiffTag::Replace => "changed",
                DiffTag::Delete => "removed",
            };
            Some(ChangeSpan {
                start,
                end: range.end.max(start),
                style,
            })
        })
        .collect()
}

impl QuickDiff {
    pub(super) fn invalidate(&mut self) {
        self.epoch += 1;
        self.cache.clear();
    }
}

impl App {
    pub(super) fn reset_quick_diff(&mut self) {
        self.quick.invalidate();
        self.render(false);
    }
    pub(super) fn sync_quick(&mut self) {
        let active = self.tabs.active;
        let other = self.panes.other;
        self.quick
            .cache
            .retain(|id, _| Some(*id) == active || Some(*id) == other);
        for (vp, id) in [(self.ui.viewport, active), (self.ui.peer, other)] {
            let Some(doc) = id.and_then(|id| self.tabs.docs.iter().find(|d| d.id == id)) else {
                vp.changes(None);
                continue;
            };
            let Some(path) = doc
                .path
                .as_ref()
                .filter(|_| doc.text.len() as u64 <= workspace::MAX_BYTES)
            else {
                vp.changes(None);
                continue;
            };
            let id = doc.id;
            let same = self
                .quick
                .cache
                .get(&id)
                .filter(|cache| cache.path == *path);
            if let Some(cache) = same
                && (cache.busy || cache.revision == doc.revision)
            {
                vp.changes((cache.revision == doc.revision).then(|| cache.marks.clone()));
                continue;
            }
            let Some(root) = self.repository_owner(path) else {
                vp.changes(None);
                continue;
            };
            let rel = path.strip_prefix(root).unwrap();
            let untracked = self.repository().ok().filter(|s| s.root == root).map(|s| {
                s.changes
                    .iter()
                    .any(|c| c.path == rel && c.group == git::Group::Untracked)
            });
            let root = root.to_owned();
            let base = same.and_then(|cache| cache.base.clone());
            let (bus, epoch, path, text) = (
                self.bus.clone(),
                self.quick.epoch,
                path.clone(),
                doc.text.clone(),
            );
            self.quick.next += 1;
            let job = self.quick.next;
            self.quick.cache.insert(
                id,
                Entry {
                    path: path.clone(),
                    revision: doc.revision,
                    job,
                    busy: true,
                    base: base.clone(),
                    marks: Arc::default(),
                },
            );
            vp.changes(None);
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(100));
                let base = base.or_else(|| {
                    if git::discovery::checked_root(&root).is_err() {
                        return None;
                    }
                    if untracked.unwrap_or_else(|| git::is_untracked(&root, &path)) {
                        Some(Arc::from(""))
                    } else {
                        git::index_text(&root, &path).ok().map(|raw| {
                            Arc::from(
                                raw.trim_start_matches('\u{feff}')
                                    .replace("\r\n", "\n")
                                    .replace('\r', "\n"),
                            )
                        })
                    }
                });
                let marks = base.as_ref().map_or_else(Vec::new, |old| diff(old, &text));
                bus.post(Message::Quick(ResultSet {
                    epoch,
                    id,
                    job,
                    marks,
                    base,
                }));
            });
        }
    }
    pub(super) fn quick_result(&mut self, result: ResultSet) {
        if self.quick.epoch != result.epoch {
            return;
        }
        if let Some(entry) = self.quick.cache.get_mut(&result.id)
            && entry.job == result.job
        {
            entry.busy = false;
            entry.marks = Arc::new(result.marks);
            entry.base = result.base;
            self.render(false);
        }
    }

    pub(super) fn quick_change(&mut self, cmd: &str) -> Result<(), String> {
        if self.diff_open() {
            return Err("Close the diff to navigate changes".into());
        }
        let doc = self.tabs.current().ok_or("Open a file first")?;
        let entry = self
            .quick
            .cache
            .get(&doc.id)
            .ok_or("File is outside source control")?;
        if entry.busy || entry.revision != doc.revision {
            return Err("Computing changes…".into());
        }
        let before = entry.base.clone().ok_or("Index version unavailable")?;
        if cmd == "compareIndex" {
            let text = doc.text.clone();
            let title = format!("Index → {}", relative(&self.root, &entry.path));
            let (bus, id) = (self.bus.clone(), self.comparison);
            thread::spawn(move || {
                let result = compare::compare_text(&before, &text).map(|diff| (title, diff));
                bus.post(Message::Comparison(id, result));
            });
            return Ok(());
        }
        if entry.marks.is_empty() {
            return Err("No unstaged changes".into());
        }
        let cursor = self.editors[&doc.id].cursor(doc).0;
        let marks = &entry.marks;
        let index = if cmd == "nextChange" {
            marks.partition_point(|m| m.start <= cursor) % marks.len()
        } else {
            let count = marks.partition_point(|m| m.start < cursor);
            (count + marks.len() - 1) % marks.len()
        };
        let line = marks[index].start;
        let message = format!("Change {} of {}", index + 1, marks.len());
        self.show(Some((line, 1)));
        self.status(message);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn added_changed_and_removed_include_endpoints_and_fold_headers() {
        let marks = diff(
            "one\ntwo\nthree\nfour\nfive\n",
            "one\nTWO\nthree\ninsert\nfour\n",
        );
        assert_eq!(
            marks
                .iter()
                .map(|m| (m.start, m.end, m.style))
                .collect::<Vec<_>>(),
            vec![(2, 2, "changed"), (4, 4, "added"), (6, 6, "removed")]
        );
        assert_eq!(diff("one\ntwo", "one\n")[0].start, 2);
        assert_eq!(diff("", "hello\n")[0].style, "added");
        assert!(diff("same", "same").is_empty());
    }
}
