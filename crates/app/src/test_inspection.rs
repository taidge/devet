//! Full retained test messages and frame navigation. Neither the editor nor
//! the clipboard accepts text or a source path directly from a UI command.
use super::*;
use crate::language::Location;
use devet_testing::{inspection::inspect_test, results::Record};
use std::path::Component;

const GONE: &str = "This test message is no longer selected";
const BAD: &str = "Unknown test message action";
const NO_FRAME: &str = "No source for this frame in the current workspace";

fn numeric(s: Option<&str>) -> Result<usize, String> {
    s.filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| BAD.into())
}

fn frame_path(root: &Path, record: &Record, case: usize, path: &Path) -> Result<PathBuf, String> {
    // A backtrace is untrusted output. Reject ambiguous relative paths,
    // drive-relative and parent components before asking the filesystem.
    if path.components().any(|p| matches!(p, Component::ParentDir))
        || (path.is_absolute() && !path.starts_with(root))
    {
        return Err(NO_FRAME.into());
    }
    let suffix = path.strip_prefix(root).unwrap_or(path);
    if suffix.components().any(|c| match c {
        Component::CurDir => false,
        Component::Normal(s) => s.to_string_lossy().contains([':', '\0']),
        _ => true,
    }) {
        return Err(NO_FRAME.into());
    }
    let package = record
        .cases
        .get(case)
        .and_then(|c| c.manifest.parent())
        .filter(|dir| dir.starts_with(root))
        .ok_or(NO_FRAME)?;
    let mut found = None;
    for base in [package, root] {
        let candidate = base.join(path);
        if let Some(file) = work_file(root, &candidate) {
            if file != candidate || found.as_ref().is_some_and(|old| old != &file) {
                return Err(NO_FRAME.into());
            }
            found = Some(file);
        }
    }
    found.ok_or_else(|| NO_FRAME.into())
}

impl App {
    pub(super) fn selected_test_action(&mut self, cmd: &str) -> Result<(), String> {
        let s = &self.jobs.tests;
        let (run, case, index, _) = s
            .browser
            .selected_message(&s.history)
            .ok_or("Select a test message in Test Results first")?;
        if cmd == "testing.rerunWithBacktrace" {
            return self.result_command(&format!("testing.results.trace:{run}:case:{case}"));
        }
        self.inspect_test_message(&format!("{run}:{case}:{index}:text"))
    }

    pub(super) fn inspect_test_message(&mut self, request: &str) -> Result<(), String> {
        let mut parts = request.split(':');
        let run = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or(BAD)?;
        let case = numeric(parts.next())?;
        let index = numeric(parts.next())?;
        let kind = parts.next().ok_or(BAD)?;
        let frame = if matches!(kind, "frame" | "preview") {
            Some(numeric(parts.next())?)
        } else {
            None
        };
        if parts.next().is_some() {
            return Err(BAD.into());
        }
        let s = &self.jobs.tests;
        if !s
            .browser
            .selected_message(&s.history)
            .is_some_and(|(r, c, i, _)| (r, c, i) == (run, case, index))
        {
            return Err(GONE.into());
        }
        let record = s.history.get(run).ok_or(GONE)?;
        let test = record.cases.get(case).ok_or(GONE)?;
        let message = s
            .history
            .messages(run, case)
            .into_iter()
            .nth(index)
            .ok_or(GONE)?;
        let inspection = inspect_test(&message, test);
        let name = format!(
            "{} · {} · Run #{run} · Message {}",
            test.name,
            test.target,
            index + 1
        );
        if let Some(n) = frame {
            let (file, line, column) = inspection
                .frames
                .get(n)
                .and_then(|item| item.location.as_ref())
                .ok_or(NO_FRAME)?;
            let path = frame_path(&self.root, record, case, file)?;
            let (line, column) = (*line, *column);
            let text = self.test_source_text(record, &path, line)?;
            if column == 0 || column > text.lines().nth(line - 1).map_or(0, str::len) + 1 {
                return Err(NO_FRAME.into());
            }
            if kind == "frame" {
                self.close_test_snapshot();
                self.navigate(Location { path, line, column });
            } else {
                let title = format!("{}:{line}:{column} · {name}", relative(&self.root, &path));
                self.open_test_snapshot(run, title, text, Some((line, column)));
            }
            return Ok(());
        }

        let (title, text) = match kind {
            "text" => (format!("Test Message · {name}"), inspection.text),
            "left" | "right" | "copyLeft" | "copyRight" => {
                let pair = inspection
                    .assertion
                    .ok_or("No assertion values for this message")?;
                let (side, value) = if matches!(kind, "left" | "copyLeft") {
                    ("Left", pair.left)
                } else {
                    ("Right", pair.right)
                };
                if kind.starts_with("copy") {
                    self.bottom
                        .clipboard()?
                        .set_text(value)
                        .map_err(|e| e.to_string())?;
                    self.status(format!("Copied {side} assertion value"));
                    return Ok(());
                }
                (format!("{side} · {name}"), value)
            }
            _ => return Err(BAD.into()),
        };
        self.open_test_snapshot(run, title, text, None);
        Ok(())
    }
}

#[cfg(test)]
#[path = "test_inspection_tests.rs"]
mod tests;
