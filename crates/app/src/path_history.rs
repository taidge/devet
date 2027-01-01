//! Editor participation in file-only workspace changes. A path cannot
//! receive both a marker and a text transaction for the same journal step.
use super::*;

impl Entry {
    fn path_only(&self, op: &Operation) -> bool {
        !op.directory
            && self.buffers.as_ref().is_none_or(|group| {
                !group.0.iter().any(|edit| {
                    edit.old != edit.new
                        && op
                            .source
                            .iter()
                            .chain(&op.target)
                            .any(|path| path == &edit.after || Some(path) == edit.before.as_ref())
                })
            })
    }

    pub(super) fn path_member(&self, path: &Path) -> bool {
        self.files
            .operations()
            .iter()
            .any(|op| op.target.as_deref() == Some(path) && self.path_only(op))
    }

    pub(super) fn check_paths(&self, app: &App, redo: bool) -> Result<(), String> {
        let id = &self.resource;
        for op in self
            .files
            .operations()
            .iter()
            .filter(|op| self.path_only(op))
        {
            let Some(path) = op.target.as_deref() else {
                continue;
            };
            let matches = if let Some(doc) = app.tabs.find_path(path) {
                app.editors
                    .get(&doc)
                    .is_some_and(|e| e.is_path_history(redo, id))
            } else {
                app.closed_history.path_ready(&app.root, path, redo, id)
            };
            if !matches {
                return Err(format!(
                    "File history changed in {} · replay newer edits first",
                    relative(&app.root, path)
                ));
            }
        }
        Ok(())
    }

    // The journal has succeeded but tabs are still at their source paths.
    // Creation has no source tab. Removal discards its clean tab. In both
    // cases opening the result later reconstructs the markers from the log.
    pub(super) fn advance_paths(
        &self,
        app: &mut App,
        direction: Direction,
        checkpoints: &[(u64, usize)],
    ) {
        let id = &self.resource;
        for op in self
            .files
            .operations()
            .iter()
            .filter(|op| self.path_only(op))
        {
            // New and restored files must not inherit an older occupant's stack.
            if let Some(to) = &op.target {
                app.closed_history.invalidate_path(to);
            }
            if op.target.is_none()
                && let Some(from) = &op.source
            {
                app.closed_history.invalidate_path(from);
            }
            if op.kind != Kind::Move {
                continue;
            }
            let (Some(from), Some(to)) = (&op.source, &op.target) else {
                continue;
            };
            let replay = match direction {
                Direction::Forward => None,
                Direction::Undo => Some(false),
                Direction::Redo => Some(true),
            };
            if let Some(doc) = app.tabs.find_path(from) {
                let editor = app.editors.entry(doc).or_default();
                if self.buffers.is_none() {
                    let checkpoint = checkpoints
                        .iter()
                        .find(|(d, _)| *d == doc)
                        .map_or(0, |(_, n)| *n);
                    if let Some(redo) = replay {
                        editor.complete_path_history(redo, id, checkpoint);
                    } else {
                        editor.begin_async_path_history(id, checkpoint);
                    }
                } else if let Some(redo) = replay {
                    assert!(
                        editor.replay_path_history(redo, id),
                        "validated path marker"
                    );
                } else {
                    editor.begin_path_history(id);
                }
            } else {
                app.closed_history
                    .move_path(&app.root, from, to, id, replay);
            }
        }
    }
}

impl History {
    // Walk backwards through consecutive aliases of this file in each
    // direction. A text transaction is never reconstructed from a path.
    fn path_chain<'a>(stack: &'a [Arc<Entry>], current: &Path) -> Vec<&'a ResourceId> {
        let mut ids = Vec::new();
        let mut path = current;
        for entry in stack.iter().rev() {
            let Some(op) = entry
                .files
                .operations()
                .iter()
                .find(|op| op.target.as_deref() == Some(path))
            else {
                continue;
            };
            if !entry.path_only(op) || !entry.files.owns_file(path, current) {
                break;
            }
            ids.push(&entry.resource);
            if op.kind != Kind::Move {
                break;
            }
            let Some(previous) = op.source.as_deref() else {
                break;
            };
            path = previous;
        }
        ids
    }
}

impl App {
    pub(in crate::app) fn attach_path_history(&mut self, doc: u64, path: &Path) {
        let history = &self.files.history;
        for (redo, stack) in [(false, &history.undo), (true, &history.redo)] {
            for resource in History::path_chain(stack, path).into_iter().rev() {
                self.editors
                    .entry(doc)
                    .or_default()
                    .push_path_history(resource, redo);
            }
        }
    }
}
