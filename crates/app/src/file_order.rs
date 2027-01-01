//! File history uses the original operation order, including after replay.
//! Only resources shared with a closer transaction can block a candidate.
use super::*;

fn key(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(value) = path.to_str() {
        return PathBuf::from(value.to_lowercase());
    }
    path.to_owned()
}

impl Entry {
    pub(super) fn keys(files: &Step, buffers: Option<&BufferGroup>) -> Arc<[PathBuf]> {
        let mut paths = Vec::new();
        for op in files.operations() {
            // A copy's inverse removes only the destination. It never reads
            // the source again, even on redo.
            if op.kind != Kind::Copy {
                paths.extend(op.source.iter().map(|p| key(p)));
            }
            paths.extend(op.target.iter().map(|p| key(p)));
        }
        if let Some(group) = buffers {
            for edit in &group.0 {
                paths.push(key(&edit.after));
                paths.extend(edit.before.iter().map(|p| key(p)));
            }
        }
        paths.sort_unstable();
        paths.dedup();
        paths.into()
    }

    fn overlaps(&self, other: &Entry) -> bool {
        self.paths.iter().any(|a| {
            other
                .paths
                .iter()
                .any(|b| a.starts_with(b) || b.starts_with(a))
        })
    }
}

impl History {
    fn stack(&self, direction: Direction) -> &[Arc<Entry>] {
        match direction {
            Direction::Undo => &self.undo,
            Direction::Redo => &self.redo,
            Direction::Forward => &[],
        }
    }

    /// Both stacks keep the closest operation at the end. An entire group
    /// is blocked if even one of its paths has a newer dependency.
    pub(super) fn closest(
        &self,
        direction: Direction,
        accept: impl Fn(&Entry) -> bool,
    ) -> Option<&Arc<Entry>> {
        let stack = self.stack(direction);
        (0..stack.len()).rev().find_map(|i| {
            let step = &stack[i];
            (accept(step) && !stack[i + 1..].iter().any(|later| step.overlaps(later)))
                .then_some(step)
        })
    }

    // Removing a redo step also invalidates everything built on top of it,
    // including transitive dependencies across a multi-file operation.
    fn cut_branch(stack: &mut Vec<Arc<Entry>>, change: &Entry) {
        let mut invalid = Vec::new();
        for entry in stack.iter().rev() {
            if entry.overlaps(change)
                || invalid
                    .iter()
                    .any(|other: &Arc<Entry>| entry.overlaps(other))
            {
                invalid.push(entry.clone());
            }
        }
        stack.retain(|entry| !invalid.iter().any(|dead| Arc::ptr_eq(entry, dead)));
    }

    pub(super) fn record(&mut self, direction: Direction, step: Arc<Entry>) {
        self.revision += 1;
        if direction != Direction::Forward {
            let stack = if direction == Direction::Undo {
                &mut self.undo
            } else {
                &mut self.redo
            };
            let index = stack
                .iter()
                .position(|s| s.order == step.order)
                .expect("validated journal entry");
            stack.remove(index);
            for entry in self.undo.iter().chain(&self.redo) {
                entry.files.rebind(&step.files);
            }
        } else {
            Self::cut_branch(&mut self.redo, &step);
        }
        if !step.files.reversible() || step.retained_bytes() > MAX_BYTES {
            Self::cut_branch(&mut self.undo, &step);
            Self::cut_branch(&mut self.redo, &step);
            return;
        }
        if direction == Direction::Undo {
            let index = self.redo.partition_point(|e| e.order > step.order);
            self.redo.insert(index, step);
        } else {
            let index = self.undo.partition_point(|e| e.order < step.order);
            self.undo.insert(index, step);
        }
        let mut bytes: usize = self
            .undo
            .iter()
            .chain(&self.redo)
            .map(|s| s.retained_bytes())
            .sum();
        while self.undo.len() + self.redo.len() > MAX_STEPS || bytes > MAX_BYTES {
            let stack = if self.undo.len() > self.redo.len() {
                &mut self.undo
            } else {
                &mut self.redo
            };
            bytes -= stack.remove(0).retained_bytes();
        }
    }
}
