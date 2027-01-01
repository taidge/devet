//! Native virtual test rows.
use super::*;
use crate::app::Action;
use crate::product_icon_ui::{Icons, picture};
use devet_config::theme::{Rgba, Theme};
use devet_testing::State;
use devet_testing::decorations::Projection;

#[cfg(test)]
#[path = "test_marks_tests.rs"]
mod tests;

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct Run {
    label: String,
    icon: &'static str,
    fallback: &'static str,
    color: Rgba,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct Failure {
    col: usize,
    text: String,
    cells: usize,
}

/// Part of the keyed visual line: reusing a row requires the exact document,
/// discovery and revision that supplied both commands.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct Target {
    doc: u64,
    revision: u64,
    generation: u64,
    line: usize,
}

impl Target {
    fn command(self, inline: bool) -> String {
        let op = if inline { "peek" } else { "run" };
        format!(
            "testing.editor.{op}:{}:{}:{}:{}",
            self.doc, self.revision, self.generation, self.line
        )
    }

    fn enabled(self, viewport: Viewport, inline: bool) -> bool {
        viewport.tests.with_untracked(|p| {
            p.as_ref().is_some_and(|p| {
                self.doc == p.doc
                    && self.revision == p.revision
                    && self.generation == p.generation
                    && if inline { p.inline } else { p.gutter }
            })
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) struct Decorations {
    target: Target,
    run: Option<Run>,
    failure: Option<Failure>,
}

fn glyph(state: Option<State>, many: bool, theme: &Theme) -> (&'static str, &'static str, Rgba) {
    let (icon, text, key, default): (_, _, _, u32) = match state {
        Some(State::Passed) => ("testing-passed-icon", "✓", "testing.iconPassed", 0x90C7A5FF),
        Some(State::Failed) => ("testing-failed-icon", "×", "testing.iconFailed", 0xF48D8CFF),
        Some(State::Errored) => ("testing-error-icon", "!", "testing.iconErrored", 0xF48D8CFF),
        Some(State::Running) => ("loading", "◌", "testing.iconQueued", 0x91B6FFFF),
        Some(State::Queued) => ("testing-queued-icon", "◷", "testing.iconQueued", 0x91B6FFFF),
        Some(State::Skipped | State::Cancelled) => (
            "testing-skipped-icon",
            "↷",
            "testing.iconSkipped",
            0x9AA9BFFF,
        ),
        None if many => ("testing-run-all-icon", "»", "testing.runAction", 0x90C7A5FF),
        None => ("testing-run-icon", "▶", "testing.runAction", 0x90C7A5FF),
    };
    (
        icon,
        text,
        theme.ui(key).unwrap_or_else(|| default.to_be_bytes()),
    )
}

fn failure(line: &Line, cols: usize, message: &str) -> Option<Failure> {
    // hint_col is only supplied for a visible EOL on the last segment.
    // Preserve the folded-line caption and leave the debugger its full width.
    if line.pinned || line.fold.unwrap_or(0) != 0 {
        return None;
    }
    let mut col = line.hint_col? + 1;
    if let Some((at, value)) = &line.value {
        col = col.max(at + value.width() + 1);
    }
    let available = cols.saturating_sub(col);
    if available < 5 {
        return None;
    }
    let message = if message.trim().is_empty() {
        "Test failed"
    } else {
        message
    };
    let text = format!("× {}", debug_value_ui::fit(message, available - 3));
    let cells = (text.width() + 1).min(available);
    Some(Failure { col, text, cells })
}

pub(super) fn project(
    p: &Projection,
    line: &Line,
    cols: usize,
    theme: &Theme,
) -> Option<Box<Decorations>> {
    let mark = p.file.lines.get(&line.number)?;
    let run = (p.gutter && !line.continued && !mark.ids.is_empty()).then(|| {
        let (icon, fallback, color) = glyph(mark.state, mark.ids.len() > 1, theme);
        Run {
            label: mark.label.clone(),
            icon,
            fallback,
            color,
        }
    });
    let failure = if p.inline && !mark.messages.is_empty() {
        failure(line, cols, &mark.message)
    } else {
        None
    };
    if run.is_none() && failure.is_none() {
        return None;
    }
    let target = Target {
        doc: p.doc,
        revision: p.revision,
        generation: p.generation,
        line: line.number,
    };
    Some(Box::new(Decorations {
        target,
        run,
        failure,
    }))
}

// One geometry for drawing, native mouse routing and test probes. Vertical
// coordinates here are local to the virtual row, not the whole viewport.
#[derive(Clone, Copy)]
struct Area(f64, f64, f64, f64);

impl Area {
    fn style(self) -> Style {
        at(self.0, self.1)
            .width(Length::Px(self.2))
            .height(Length::Px(self.3))
    }

    fn contains(self, px: f64, py: f64) -> bool {
        (self.0..self.0 + self.2).contains(&px) && (self.1..self.1 + self.3).contains(&py)
    }
}

impl Decorations {
    pub(super) fn has_run(&self) -> bool {
        self.run.is_some()
    }

    pub(super) fn failure_end(&self) -> Option<usize> {
        self.failure.as_ref().map(|f| f.col + f.cells)
    }

    fn area(&self, inline: bool) -> Option<Area> {
        if inline {
            let failure = self.failure.as_ref()?;
            Some(Area(x(failure.col), 2., failure.cells as f64 * CELL, 19.))
        } else {
            self.run.as_ref()?;
            Some(if self.target.line >= 100 {
                Area(30., 0., 14., 12.)
            } else {
                Area(30., 2., 14., 20.)
            })
        }
    }

    pub(super) fn append(
        self: Box<Self>,
        mut row: glory::ui::View,
        viewport: Viewport,
        send: impl Fn(Action) + Clone + 'static,
    ) -> glory::ui::View {
        let target = self.target;
        let action = |inline| {
            let send = send.clone();
            move || {
                // The old callback can outlive the projection until the next
                // layout pass. Never resolve it against a replacement test.
                if target.enabled(viewport, inline) {
                    send(Action::Cmd(target.command(inline)));
                }
            }
        };
        let run = self.area(false);
        let failure = self.area(true);
        if let (Some(area), Some(run)) = (run, self.run) {
            let small = target.line >= 100;
            let mut button = sapid::button()
                .unstyled()
                .name(format!("Run Test · {}", run.label))
                .class(if small {
                    "dv-test-run small"
                } else {
                    "dv-test-run"
                })
                .style(area.style().fg(Some(run.color)))
                .on_press(action(false));
            button = if let Some(icons) = viewport.test_icons.get_untracked() {
                button.fill(picture(
                    icons,
                    run.icon,
                    if small { 11. } else { 14. },
                    move |_| run.color,
                    move || text().selectable(false).content(run.fallback),
                ))
            } else {
                button.label(run.fallback)
            };
            row = row.fill(button);
        }
        if let (Some(area), Some(failure)) = (failure, self.failure) {
            row = row.fill(
                sapid::button()
                    .unstyled()
                    .name(format!("Peek Test Error · Line {}", target.line))
                    .class("dv-test-error")
                    .style(area.style())
                    .label(failure.text)
                    .on_press(action(true)),
            );
        }
        row
    }
}

impl Viewport {
    pub(crate) fn test_icons(self, icons: Icons) {
        self.test_icons.revise(|slot| *slot = Some(icons));
    }

    pub(crate) fn test_marks(self, projection: Option<Projection>) {
        let unchanged = self.tests.with_untracked(|old| match (old, &projection) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.doc == b.doc
                    && a.revision == b.revision
                    && a.generation == b.generation
                    && a.gutter == b.gutter
                    && a.inline == b.inline
                    && Arc::ptr_eq(&a.file, &b.file)
            }
            _ => false,
        });
        if !unchanged {
            self.tests.revise(|p| *p = projection);
        }
    }

    pub(crate) fn test_at(self, x: f64, y: f64) -> bool {
        if !x.is_finite() || !y.is_finite() || y < TOP {
            return false;
        }
        let i = ((y - TOP) / LINE) as usize;
        let local = y - TOP - i as f64 * LINE;
        self.lines.with_untracked(|rows| {
            let Some(mark) = rows.get(i).and_then(|line| line.tests.as_ref()) else {
                return false;
            };
            [false, true].into_iter().any(|inline| {
                mark.area(inline).is_some_and(|a| a.contains(x, local))
                    && mark.target.enabled(self, inline)
            })
        })
    }

    #[cfg(test)]
    pub(crate) fn painted_test(self, line: usize, inline: bool) -> Option<(String, (f64, f64))> {
        self.lines.with_untracked(|rows| {
            rows.iter().enumerate().find_map(|(i, row)| {
                let mark = row.tests.as_ref().filter(|_| row.number == line)?;
                let Area(x, y, w, h) = mark.area(inline)?;
                Some((
                    mark.target.command(inline),
                    (x + w / 2., TOP + i as f64 * LINE + y + h / 2.),
                ))
            })
        })
    }
}
