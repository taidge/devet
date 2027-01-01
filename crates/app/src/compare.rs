//! Snapshot unsaved buffers in memory. No repository or temporary files needed.
use super::*;
use crate::git::{self, Patch};
use std::time::Duration;

enum Baseline {
    Disk(PathBuf),
    Editor(String),
}

pub(super) fn compare_text(before: &str, after: &str) -> Result<Patch, String> {
    // Bound tokenization cost even for files consisting of mostly newlines.
    if before.len().max(after.len()) > workspace::MAX_BYTES as usize
        || before.lines().chain(after.lines()).take(200_001).count() > 200_000
    {
        return Err("Comparison exceeds 2 MiB per file or 200,000 total lines".into());
    }
    let diff = similar::TextDiff::configure()
        .timeout(Duration::from_millis(750))
        .diff_lines(before, after);
    Ok(git::parse_patch(
        &diff.unified_diff().context_radius(3).to_string(),
    ))
}

impl App {
    pub(super) fn compare(&mut self, disk: bool) -> Result<(), String> {
        let active = self.tabs.current().ok_or("No active file")?;
        let label = |doc: &Document| {
            doc.path
                .as_ref()
                .map(|p| relative(&self.root, p))
                .unwrap_or_else(|| doc.title.clone())
        };
        let (title, base, after) = if disk {
            let path = active
                .path
                .clone()
                .ok_or("Save this file first or compare two editors")?;
            (
                format!("{}   ·   Disk → Editor", label(active)),
                Baseline::Disk(path),
                active.text.clone(),
            )
        } else {
            let other = self
                .tabs
                .docs
                .iter()
                .find(|d| Some(d.id) == self.panes.other)
                .ok_or("Split the editor and open a file on each side")?;
            let (left, right) = if self.panes.right {
                (other, active)
            } else {
                (active, other)
            };
            (
                format!("{} → {}", label(left), label(right)),
                Baseline::Editor(left.text.clone()),
                right.text.clone(),
            )
        };
        let (bus, id) = (self.bus.clone(), self.comparison);
        thread::spawn(move || {
            let before = match base {
                Baseline::Editor(text) => Ok(text),
                Baseline::Disk(path) => workspace::read(&path).map(|s| {
                    s.trim_start_matches('\u{feff}')
                        .replace("\r\n", "\n")
                        .replace('\r', "\n")
                }),
            };
            let result = before
                .and_then(|s| compare_text(&s, &after))
                .map(|patch| (title, patch));
            bus.post(Message::Comparison(id, result));
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn compare_does_not_write_unsaved_buffers_or_change_pane_order() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("first.txt");
        std::fs::write(&path, "\u{feff}我\r\nold\r\n").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, temp.path());
        app.open(path.clone(), Some((2, 1))).unwrap();
        let (doc, ed) = app.active().unwrap();
        ed.insert(doc, "changed ");
        app.edited();
        let wait = |app: &mut App| {
            let start = Instant::now();
            while !app.diff_open() {
                app.poll();
                assert!(start.elapsed() < Duration::from_secs(5));
                thread::sleep(Duration::from_millis(5));
            }
        };
        app.cmd("compareDisk").unwrap();
        wait(&mut app);
        assert!(app.ui.status.get_untracked().contains("Esc"));
        let lines = app.ui.scm.lines.get_untracked();
        assert_eq!(lines.iter().filter(|l| l.style == "added").count(), 1);
        assert!(lines.iter().any(|l| l.text.ends_with("+changed old")));
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            "\u{feff}我\r\nold\r\n"
        );
        app.cmd("closeDiff").unwrap();
        assert_eq!(app.ui.status.get_untracked(), "Modified");
        app.cmd("split").unwrap();
        app.cmd("new").unwrap();
        app.cmd("leftPane").unwrap();
        app.cmd("compare").unwrap();
        wait(&mut app);
        assert!(
            app.ui
                .scm
                .lines
                .get_untracked()
                .iter()
                .any(|l| l.text.ends_with("-changed old"))
        );
        app.cmd("closeDiff").unwrap();
        assert!(app.tabs.current().unwrap().dirty());
        assert!(!app.panes.right);
    }
}
