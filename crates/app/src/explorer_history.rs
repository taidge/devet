//! The Explorer owns a workspace-local journal shared with editor histories.
//! Ordinary file jobs run on a worker. Bounded workspace edits also own
//! editor changes, so validation and replay must share a single UI turn.
use super::*;
use crate::app::resource_buffers::BufferGroup;
use crate::kernel::ResourceId;
use workspace::ops::journal::{self, Step};

#[path = "file_order.rs"]
mod file_order;
#[path = "path_history.rs"]
mod path_history;

#[cfg(test)]
#[path = "explorer_resource_history_tests.rs"]
mod resource_tests;

const MAX_STEPS: usize = 50;
const MAX_BYTES: usize = 64 * 1024 * 1024;

struct Entry {
    order: u64,
    source: Source,
    paths: Arc<[PathBuf]>,
    // Shared by both directions of the same journal operation.
    resource: ResourceId,
    root: PathBuf,
    files: Step,
    buffers: Option<Arc<BufferGroup>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Explorer,
    Workspace,
}

impl Entry {
    fn retained_bytes(&self) -> usize {
        self.files.retained_bytes()
            + self
                .paths
                .iter()
                .map(|p| size_of::<PathBuf>() + p.capacity())
                .sum::<usize>()
            + self.root.as_os_str().len()
            + self
                .buffers
                .as_ref()
                .map_or(0, |group| group.retained_bytes())
    }
}

#[derive(Default)]
pub(super) struct History {
    undo: Vec<Arc<Entry>>,
    redo: Vec<Arc<Entry>>,
    revision: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Forward,
    Undo,
    Redo,
}
impl Direction {
    fn label(self) -> &'static str {
        match self {
            Self::Forward => "Move Files",
            Self::Undo => "Undo File Operation",
            Self::Redo => "Redo File Operation",
        }
    }
}

impl History {
    fn head(&self, direction: Direction) -> Option<&Arc<Entry>> {
        match direction {
            Direction::Undo => self.undo.last(),
            Direction::Redo => self.redo.last(),
            Direction::Forward => None,
        }
    }
    pub(super) fn available(&self, redo: bool) -> bool {
        if redo {
            !self.redo.is_empty()
        } else {
            !self.undo.is_empty()
        }
    }
}

enum Job {
    Apply(Vec<Operation>),
    Reverse(Direction, Arc<Entry>),
}

pub(in crate::app) struct ReviewChange {
    pub(in crate::app) editor: Option<(u64, u64, Option<u64>)>,
    root: PathBuf,
    revision: u64,
    job: Job,
}

pub(in crate::app) struct Completed {
    prior: Option<Arc<Entry>>,
    checkpoints: Vec<(u64, usize)>,
    root: PathBuf,
    direction: Direction,
    open_created: bool,
    result: Result<Step, String>,
}

// Convert the prior step to the actual proposed source/destination pairs.
// In particular, undoing a copy removes the copy, never its original.
fn proposed(op: &Operation, reverse: bool) -> (Option<&Path>, Option<&Path>) {
    if !reverse {
        return (op.source.as_deref(), op.target.as_deref());
    }
    let target = match op.kind {
        Kind::Move | Kind::Trash => op.source.as_deref(),
        _ => None,
    };
    (op.target.as_deref(), target)
}

// Keep synchronous resource edits inside the journal's reversible subset.
// In addition to the maximum inverse data budget, reserve room for both
// directions' operation records, file identities and implicit parent paths.
fn check_resource_ops(root: &Path, ops: &[Operation], group: &BufferGroup) -> Result<(), String> {
    const JOURNAL_DATA: usize = 16 * 1024 * 1024;
    const LIMIT: &str = "Workspace edit is too large for file history";
    if ops.is_empty() || ops.len() > 32 {
        return Err("Expected 1 to 32 workspace file operations".into());
    }
    let mut bytes = JOURNAL_DATA.saturating_add(group.retained_bytes());
    let mut input = JOURNAL_DATA as u64;
    for op in ops {
        if op.directory || !matches!(op.kind, Kind::File | Kind::Move | Kind::Trash | Kind::Copy) {
            return Err("Unsupported workspace file operation".into());
        }
        // Recreate the operation under the current root to compare both its
        // private root and its stamp, even for a nested workspace.
        let name = op
            .target
            .as_deref()
            .map(|p| relative(root, p))
            .unwrap_or_default();
        let current = Operation::prepare(root, op.kind, op.source.as_deref(), &name)?;
        if &current != op {
            return Err("Workspace file operation changed · review again".into());
        }
        if let Some(source) = &op.source {
            let size = source.symlink_metadata().map_err(|e| e.to_string())?.len();
            if size > workspace::MAX_BYTES {
                return Err(LIMIT.into());
            }
            input = input.checked_sub(size).ok_or(LIMIT)?;
        }
        for path in op.source.iter().chain(&op.target) {
            for item in path.ancestors() {
                bytes = bytes.saturating_add(1024 + 4 * item.as_os_str().len());
                if bytes > MAX_BYTES {
                    return Err(LIMIT.into());
                }
                if item == root {
                    break;
                }
            }
        }
    }
    Ok(())
}

impl App {
    pub(in crate::app) fn file_generation(&self) -> u64 {
        self.files.history.revision
    }
    fn check_file_ops(
        &self,
        ops: &[Operation],
        reverse: bool,
        undo_buffers: Option<&BufferGroup>,
    ) -> Result<(), String> {
        if self.files.busy || self.git_writing() {
            return Err("Workspace busy".into());
        }
        for op in ops {
            let (from, to) = proposed(op, reverse);
            if let Some(target) = to {
                if self
                    .tabs
                    .docs
                    .iter()
                    .any(|doc| doc.path.as_deref().is_some_and(|p| p.starts_with(target)))
                {
                    return Err("Destination is already open in the editor".into());
                }
            } else if let Some(from) = from
                && !undo_buffers.is_some_and(|group| group.allows_removal(from))
            {
                self.trash_preflight(from)?;
            }
        }
        Ok(())
    }

    fn check_job(&self, job: &Job) -> Result<Vec<(usize, u64)>, String> {
        match job {
            Job::Apply(ops) => self.check_file_ops(ops, false, None).map(|_| Vec::new()),
            Job::Reverse(direction, step) => {
                if step.root != self.root
                    || !self
                        .files
                        .history
                        .closest(*direction, |s| s.order == step.order)
                        .is_some_and(|s| Arc::ptr_eq(s, step))
                {
                    return Err("File history changed · review again".into());
                }
                let undo = *direction == Direction::Undo;
                step.check_paths(self, !undo)?;
                let closed = if let Some(group) = &step.buffers {
                    group.validate(self, undo)?;
                    group.check_history(self, undo, &step.resource)?
                } else {
                    Vec::new()
                };
                self.check_file_ops(
                    step.files.operations(),
                    true,
                    if undo { step.buffers.as_deref() } else { None },
                )?;
                Ok(closed)
            }
        }
    }

    pub(in crate::app) fn apply_resource_group(
        &mut self,
        ops: Vec<Operation>,
        buffers: BufferGroup,
    ) -> Result<(), String> {
        self.resume_file_operation(ops, Some(buffers), false, false)
    }

    pub(in crate::app) fn resume_file_operation(
        &mut self,
        ops: Vec<Operation>,
        buffers: Option<BufferGroup>,
        open_created: bool,
        explorer: bool,
    ) -> Result<(), String> {
        let Some(buffers) = buffers else {
            return self.execute_file_job(Job::Apply(ops), open_created);
        };
        self.check_file_ops(&ops, false, None)?;
        check_resource_ops(&self.root, &ops, &buffers)?;
        buffers.validate(self, false)?;
        let step = journal::apply(ops)?;
        let source = if explorer {
            Source::Explorer
        } else {
            Source::Workspace
        };
        self.commit_file_step(
            Direction::Forward,
            step,
            Some(Arc::new(buffers)),
            open_created,
            None,
            &[],
            source,
        );
        Ok(())
    }

    pub(in crate::app) fn editor_resource_history(
        &mut self,
        origin: u64,
        redo: bool,
        resource: ResourceId,
    ) -> Result<(), String> {
        let direction = if redo {
            Direction::Redo
        } else {
            Direction::Undo
        };
        let entry = self
            .files
            .history
            .closest(direction, |step| step.resource == resource)
            .ok_or(
                "Workspace edit is not next in file history · replay newer file operations first",
            )?;
        let doc = self
            .tabs
            .docs
            .iter()
            .find(|d| d.id == origin)
            .ok_or("Editor closed")?;
        if !doc
            .path
            .as_deref()
            .is_some_and(|path| entry.path_member(path))
            && !entry.buffers.as_ref().is_some_and(|group| {
                group.0.iter().any(|e| {
                    let path = if redo {
                        e.before.as_ref()
                    } else {
                        Some(&e.after)
                    };
                    path.is_some() && path == doc.path.as_ref() && e.old != e.new
                })
            })
        {
            return Err("Workspace edit no longer belongs to this file".into());
        }
        self.review_file_job(
            Job::Reverse(direction, entry.clone()),
            Some((origin, doc.revision, self.tabs.active)),
        )
    }

    fn review_file_job(
        &mut self,
        job: Job,
        editor: Option<(u64, u64, Option<u64>)>,
    ) -> Result<(), String> {
        let closed = self.check_job(&job)?;
        let (direction, ops) = match &job {
            Job::Apply(ops) => (Direction::Forward, ops.as_slice()),
            Job::Reverse(d, s) => (*d, s.files.operations()),
        };
        let mut body = format!("{} · {} item(s)\n", direction.label(), ops.len());
        for op in ops {
            let (from, to) = proposed(op, direction != Direction::Forward);
            let path = |p| relative(&self.root, p);
            body.push('\n');
            body.push_str(&match (from, to) {
                (Some(a), Some(b)) => format!("{} → {}", path(a), path(b)),
                (Some(a), None) => format!("Remove {}", path(a)),
                (None, Some(b)) => format!("Restore {}", path(b)),
                _ => return Err("Invalid file operation".into()),
            });
        }
        if let Job::Reverse(_, step) = &job
            && let Some(group) = &step.buffers
            && !group.0.is_empty()
        {
            body.push_str("\n\nAlso change unsaved text in these editors:");
            for (index, edit) in group.0.iter().enumerate() {
                let path = if direction == Direction::Undo {
                    &edit.after
                } else {
                    edit.before.as_ref().unwrap_or(&edit.after)
                };
                body.push('\n');
                if closed.iter().any(|&(i, _)| i == index) {
                    body.push_str("Reopen · ");
                }
                body.push_str(&relative(&self.root, path));
            }
        }
        self.review(
            Review::Files(FileReview::Change(ReviewChange {
                editor,
                root: self.root.clone(),
                revision: self.files.history.revision,
                job,
            })),
            direction.label(),
            body,
        );
        Ok(())
    }
    pub(super) fn apply_explorer_review(&mut self, change: ReviewChange) -> Result<(), String> {
        if let Some((origin, revision, active)) = change.editor
            && (self.tabs.active != active
                || !self
                    .tabs
                    .docs
                    .iter()
                    .any(|d| d.id == origin && d.revision == revision))
        {
            return Err("Editor changed · review again".into());
        }
        if self.root != change.root || self.files.history.revision != change.revision {
            return Err("Workspace or file history changed · review again".into());
        }
        self.start_file_job(change.job, false)
    }
    pub(in crate::app) fn explorer_history(&mut self, redo: bool) -> Result<(), String> {
        self.choose_file_history(redo, false)
    }
    pub(in crate::app) fn explorer_shortcut(&mut self, redo: bool) -> Result<(), String> {
        self.choose_file_history(redo, true)
    }
    fn choose_file_history(&mut self, redo: bool, tree: bool) -> Result<(), String> {
        let settings = devet_config::settings::load(&self.root).unwrap_or_default();
        if tree
            && settings
                .get("explorer.enableUndo")
                .and_then(|v| v.as_bool())
                == Some(false)
        {
            return Err("Explorer undo is disabled".into());
        }
        let direction = if redo {
            Direction::Redo
        } else {
            Direction::Undo
        };
        let history = &self.files.history;
        let candidate = if tree {
            history.closest(direction, |step| step.source == Source::Explorer)
        } else {
            history.head(direction)
        };
        let step = candidate.cloned().ok_or(if redo {
            "No file operations to redo"
        } else {
            "No file operations to undo"
        })?;
        let confirm = match settings
            .get("explorer.confirmUndo")
            .and_then(|v| v.as_str())
        {
            Some("verbose") => true,
            Some("light") => false,
            _ => step
                .files
                .operations()
                .iter()
                .any(|op| proposed(op, true).1.is_none()),
        };
        let job = Job::Reverse(direction, step);
        if confirm {
            self.review_file_job(job, None)
        } else {
            self.start_file_job(job, false)
        }
    }
    pub(super) fn run_drop(&mut self, ops: Vec<Operation>, confirm: bool) -> Result<(), String> {
        if confirm {
            self.review_file_job(Job::Apply(ops), None)
        } else {
            self.start_file_job(Job::Apply(ops), false)
        }
    }
    pub(super) fn run_operation(&mut self, op: Operation) -> Result<(), String> {
        self.start_file_job(Job::Apply(vec![op]), true)
    }
    fn start_file_job(&mut self, job: Job, open_created: bool) -> Result<(), String> {
        if let Job::Apply(ops) = job {
            self.check_file_ops(&ops, false, None)?;
            return self.request_file_participants(ops, None, open_created);
        }
        self.execute_file_job(job, open_created)
    }
    fn execute_file_job(&mut self, job: Job, open_created: bool) -> Result<(), String> {
        let closed = self.check_job(&job)?;
        if let Job::Reverse(direction, entry) = &job
            && let Some(group) = &entry.buffers
        {
            let step = entry.files.reverse()?;
            group.reopen(self, closed);
            self.commit_file_step(
                *direction,
                step,
                Some(group.clone()),
                false,
                Some(entry),
                &[],
                entry.source,
            );
            return Ok(());
        }
        let checkpoints = self
            .editors
            .iter()
            .map(|(&doc, ed)| (doc, ed.path_checkpoint()))
            .collect();
        let bus = self.bus.clone();
        let root = self.root.clone();
        thread::Builder::new()
            .name("devet-files".into())
            .spawn(move || {
                let (direction, result, prior) = match job {
                    Job::Apply(ops) => (Direction::Forward, journal::apply(ops), None),
                    Job::Reverse(direction, step) => (direction, step.files.reverse(), Some(step)),
                };
                bus.post(Message::FileDone(Box::new(Completed {
                    root,
                    direction,
                    result,
                    open_created,
                    prior,
                    checkpoints,
                })));
            })
            .map_err(|e| e.to_string())?;
        self.files.busy = true;
        self.status("Updating files…");
        Ok(())
    }
    pub(in crate::app) fn file_done(&mut self, done: Completed) {
        if done.root != self.root {
            return;
        }
        self.files.busy = false;
        let step = match done.result {
            Ok(step) => step,
            Err(e) => {
                self.refresh();
                self.check_disk();
                self.status(e);
                return;
            }
        };
        self.commit_file_step(
            done.direction,
            step,
            None,
            done.open_created,
            done.prior.as_ref(),
            &done.checkpoints,
            Source::Explorer,
        );
    }

    #[cfg(test)]
    fn finish_file_step(
        &mut self,
        direction: Direction,
        files: Step,
        buffers: Option<Arc<BufferGroup>>,
        open_created: bool,
    ) {
        self.commit_file_step(
            direction,
            files,
            buffers,
            open_created,
            None,
            &[],
            Source::Workspace,
        );
    }

    fn commit_file_step(
        &mut self,
        direction: Direction,
        files: Step,
        buffers: Option<Arc<BufferGroup>>,
        open_created: bool,
        prior: Option<&Arc<Entry>>,
        checkpoints: &[(u64, usize)],
        source: Source,
    ) {
        let order = prior.map_or(self.files.history.revision + 1, |p| p.order);
        let paths = prior.map_or_else(
            || Entry::keys(&files, buffers.as_deref()),
            |p| p.paths.clone(),
        );
        let resource = prior.map(|p| p.resource.clone()).unwrap_or_default();
        let step = Arc::new(Entry {
            resource,
            order,
            paths,
            source,
            root: self.root.clone(),
            files,
            buffers,
        });
        self.files.history.record(direction, step.clone());
        step.advance_paths(self, direction, checkpoints);
        let ops = step.files.operations();
        // Undo edits at their post-move paths before relocating tabs. In
        // particular a new file must be clean before its tab can be closed.
        if direction == Direction::Undo
            && let Some(group) = &step.buffers
        {
            group.replay(self, true, &step.resource);
        }
        let mut kept = false;
        for op in ops {
            kept |= self.apply_file_change(op);
        }
        if direction != Direction::Undo
            && let Some(group) = &step.buffers
        {
            let resource = &step.resource;
            if direction == Direction::Forward {
                group.begin(self, resource)
            } else {
                group.replay(self, false, resource)
            }
        }
        if step
            .buffers
            .as_ref()
            .is_some_and(|group| !group.0.is_empty())
        {
            // show() below synchronizes documents and search. Consume line
            // edits now, after breakpoints have moved to their final paths.
            self.track_points();
        }
        let tree = self.focus == Focus::Explorer && self.panel == "explorer";
        self.search_version += 1;
        self.search();
        self.refresh();
        self.show(None);
        self.check_disk();
        if open_created
            && let [op] = ops
            && !op.directory
            && matches!(op.kind, Kind::File | Kind::Copy)
            && let Some(target) = &op.target
        {
            if let Err(e) = self.open(target.clone(), None) {
                self.notify_file_operations(ops);
                self.status(format!("Created · {e}"));
                return;
            }
        } else if tree {
            self.focus_tree();
        }
        self.notify_file_operations(ops);
        self.status(if kept {
            "File removed · edited copy kept in memory"
        } else if !step.files.reversible() || step.retained_bytes() > MAX_BYTES {
            "Completed · affected file history cleared because this operation cannot be undone"
        } else if direction == Direction::Undo {
            "File operation undone"
        } else if direction == Direction::Redo {
            "File operation redone"
        } else if step.buffers.is_some() {
            "Workspace file changes applied"
        } else {
            match ops[0].kind {
                Kind::Trash => "Moved to Trash",
                Kind::Move => "Moved",
                Kind::Copy => "Duplicated",
                _ => "Created",
            }
        });
    }
}
