//! Source-bound coverage decorations for either editor pane.
use super::*;
use devet_config::theme::{Rgba, Theme};
use devet_testing::coverage::Line as Counts;

pub(super) type Lines = std::collections::BTreeMap<usize, Counts>;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct CoverageMarks {
    pub doc: u64,
    pub revision: u64,
    pub lines: Arc<Lines>,
    pub inline: bool,
    pub minimap: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(super) struct Colors {
    hit: Rgba,
    miss: Rgba,
    bg: Rgba,
    fg: Rgba,
}

impl Colors {
    pub(super) fn new(theme: &Theme) -> Self {
        let color = |key: &str, fallback: &str, value: u32| {
            theme
                .ui(key)
                .or_else(|| theme.ui(fallback))
                .unwrap_or(value.to_be_bytes())
        };
        Self {
            hit: color(
                "testing.coveredGutterBackground",
                "testing.iconPassed",
                0x73C991FF,
            ),
            miss: color(
                "testing.uncoveredGutterBackground",
                "testing.iconFailed",
                0xF48D8CFF,
            ),
            bg: color(
                "testing.coverCountBadgeBackground",
                "badge.background",
                0x303B50FF,
            ),
            fg: color(
                "testing.coverCountBadgeForeground",
                "badge.foreground",
                0xE0E9FAFF,
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Status {
    Covered,
    Uncovered,
    Partial,
}

impl Status {
    fn of(counts: Counts) -> Self {
        if !counts.missed() {
            Self::Covered
        } else if counts.hits > 0 || counts.branches.covered > 0 {
            Self::Partial
        } else {
            Self::Uncovered
        }
    }

    fn class(self) -> &'static str {
        match self {
            Self::Covered => "covered",
            Self::Uncovered => "uncovered",
            Self::Partial => "partial",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Mark {
    status: Status,
    badge: Option<(usize, String)>,
}

impl Mark {
    pub(super) fn paint(self, mut row: glory::ui::View, chrome: &Chrome) -> glory::ui::View {
        // The leftmost three pixels are outside the breakpoint glyph, issue
        // dot, Git stripe, test control, number and folding affordance.
        let colors = &chrome.coverage;
        let pieces = if self.status == Status::Partial { 6 } else { 1 };
        let height = LINE / pieces as f64;
        let mut band = view()
            .class(format!("dv-coverage {}", self.status.class()))
            .style(at(0., 0.).width(Length::Px(3.)).height(Length::Px(LINE)));
        for i in 0..pieces {
            let ink = if self.status == Status::Uncovered || i % 2 == 1 {
                colors.miss
            } else {
                colors.hit
            };
            band = band.fill(
                view().style(
                    at(0., i as f64 * height)
                        .width(Length::Px(3.))
                        .height(Length::Px(height))
                        .bg(Some(ink)),
                ),
            );
        }
        row = row.fill(band);
        if let Some((col, label)) = self.badge {
            row = row.fill(
                text()
                    .selectable(false)
                    .class("dv-coverage-count")
                    .style(at(x(col), 3.).bg(Some(colors.bg)).fg(Some(colors.fg)))
                    .content(label),
            );
        }
        row
    }
}

fn badge(counts: Counts, line: &Line, cols: usize) -> Option<(usize, String)> {
    if line.pinned || line.fold.unwrap_or_default() > 0 {
        return None;
    }
    // hint_col belongs to the final visible wrap segment. Keep all existing
    // content (inlays, inline values and interactive failure buttons) intact.
    let mut col = line.hint_col? + 1;
    if let Some((at, value)) = &line.value {
        col = col.max(at + value.width() + 1);
    }
    if let Some(end) = line.tests.as_ref().and_then(|t| t.failure_end()) {
        col = col.max(end + 1);
    }
    let available = cols.saturating_sub(col + 1);
    let label = if counts.hits > 99 {
        "99+x".to_owned()
    } else {
        format!("{}x", counts.hits)
    };
    if label.width() > available {
        return None;
    }
    if counts.branches.total > 0 {
        let both = format!(
            "{label} · {}/{}",
            counts.branches.covered, counts.branches.total
        );
        if both.width() <= available {
            return Some((col, both));
        }
    }
    Some((col, label))
}

impl CoverageMarks {
    pub(super) fn project(&self, line: &Line, cols: usize) -> Option<Box<Mark>> {
        let counts = *self.lines.get(&line.number)?;
        let badge = if self.inline {
            badge(counts, line, cols)
        } else {
            None
        };
        Some(Box::new(Mark {
            status: Status::of(counts),
            badge,
        }))
    }
}

impl Viewport {
    pub(crate) fn coverage_marks(&self, marks: Option<CoverageMarks>) {
        let unchanged = self.coverage.with_untracked(|old| match (old, &marks) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.doc == b.doc
                    && a.revision == b.revision
                    && a.inline == b.inline
                    && a.minimap == b.minimap
                    && Arc::ptr_eq(&a.lines, &b.lines)
            }
            _ => false,
        });
        if !unchanged {
            self.coverage.revise(|old| *old = marks);
        }
    }

    #[cfg(test)]
    pub(crate) fn painted_coverage(self, line: usize) -> Option<(&'static str, Option<String>)> {
        self.lines.with_untracked(|rows| {
            let mut status = None;
            let mut label = None;
            for row in rows.iter().filter(|r| r.number == line) {
                if let Some(mark) = &row.coverage {
                    status = Some(mark.status.class());
                    if let Some((_, text)) = &mark.badge {
                        label = Some(text.clone());
                    }
                }
            }
            Some((status?, label))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tabs;
    use devet_testing::coverage::Count;

    fn marks(doc: &Document) -> CoverageMarks {
        let hit = Counts {
            hits: 123,
            ..Counts::default()
        };
        let partial = Counts {
            hits: 3,
            branches: Count {
                covered: 1,
                total: 2,
            },
        };
        CoverageMarks {
            doc: doc.id,
            revision: doc.revision,
            lines: Arc::new([(1, partial), (2, hit), (3, Counts::default())].into()),
            inline: true,
            minimap: true,
        }
    }

    #[test]
    fn each_pane_tracks_its_own_document_revision_and_inline_toggle() {
        let app = glory::App::memory();
        let left = Viewport::new(app.scope());
        let right = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("lib.rs".into(), "a\nb\nc\nd".into());
        let doc = tabs.current().unwrap();
        let draw =
            |vp: Viewport| vp.render(doc, &mut Editor::default(), 660., 240., false, true, true);
        let mut report = marks(doc);
        left.coverage_marks(Some(report.clone()));
        report.inline = false;
        right.coverage_marks(Some(report.clone()));
        draw(left);
        draw(right);
        assert_eq!(
            left.painted_coverage(1),
            Some(("partial", Some("3x · 1/2".into())))
        );
        assert_eq!(
            left.painted_coverage(2),
            Some(("covered", Some("99+x".into())))
        );
        assert_eq!(
            left.painted_coverage(3),
            Some(("uncovered", Some("0x".into())))
        );
        assert_eq!(left.painted_coverage(4), None);
        assert_eq!(right.painted_coverage(1), Some(("partial", None)));
        report.doc += 1;
        left.coverage_marks(Some(report));
        draw(left);
        assert_eq!(left.painted_coverage(1), None);
        assert_eq!(right.painted_coverage(2), Some(("covered", None)));
        let mut stale = marks(doc);
        stale.revision += 1;
        right.coverage_marks(Some(stale));
        draw(right);
        assert_eq!(right.painted_coverage(1), None);
        left.coverage_marks(Some(marks(doc)));
        draw(left);
        left.clear();
        draw(left);
        assert_eq!(left.painted_coverage(3), None);
    }

    #[test]
    fn badges_follow_wrapped_text_without_copying_onto_lenses_or_hiding_folded_captions() {
        let app = glory::App::memory();
        let vp = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open(
            "file.rs".into(),
            "abcdefghijAB\nfn f() {\n   x\n   y\n}\ntail".into(),
        );
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        vp.coverage_marks(Some(marks(doc)));
        ed.set_lens_lines(doc, Some(Arc::new(vec![0])));
        ed.set_wrap(doc, Some(10));
        vp.render(doc, &mut ed, x(10) + 12.5, 340., false, true, false);
        let rows = vp.lines.get_untracked();
        assert!(rows[0].lens.is_some() && rows[0].coverage.is_none());
        assert!(rows[1].coverage.as_ref().unwrap().badge.is_none());
        assert_eq!(
            rows[2].coverage.as_ref().unwrap().badge,
            Some((4, "3x".into()))
        );
        ed.set_wrap(doc, None);
        vp.render(doc, &mut ed, x(10) + 12.5, 340., false, true, false);
        assert_eq!(vp.painted_coverage(1), Some(("partial", None)));
        assert!(fold_hit(doc, &mut ed, 66., TOP + LINE * 2.));
        vp.render(doc, &mut ed, 640., 340., false, true, false);
        assert_eq!(vp.painted_coverage(2), Some(("covered", None)));
        assert_eq!(vp.painted_coverage(3), None);
    }

    #[test]
    fn debugger_and_test_failure_remain_clickable_and_take_priority_over_counts() {
        use devet_testing::decorations::{File, Mark, Projection, Subject};
        let app = glory::App::memory();
        let vp = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("file.rs".into(), "fn demo() {}".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        vp.debug_marks(&[1], &[1], &[], &[], Some(1), None, true);
        vp.inline_values(Some(Arc::new(vec![devet_editor::debug_values::Inline {
            line: 1,
            text: "x = 9".into(),
            targets: vec![(0, 16)],
        }])));
        let mark = Mark {
            ids: vec![1],
            label: "demo".into(),
            messages: vec![Subject { run: 2, case: 0 }],
            message: "测试失败".into(),
            ..Mark::default()
        };
        vp.test_marks(Some(Projection {
            doc: doc.id,
            revision: doc.revision,
            generation: 7,
            gutter: true,
            inline: true,
            file: Arc::new(File {
                lines: [(1, mark)].into(),
            }),
        }));
        vp.coverage_marks(Some(marks(doc)));
        vp.render(doc, &mut ed, 800., 240., false, true, false);
        let rows = vp.lines.get_untracked();
        let row = &rows[0];
        assert!(row.debug.point && row.debug.current);
        let end = row.tests.as_ref().unwrap().failure_end().unwrap();
        let (col, _) = row.coverage.as_ref().unwrap().badge.as_ref().unwrap();
        assert!(*col > end);
        vp.render(doc, &mut ed, x(end) + 12.5, 240., false, true, false);
        assert_eq!(vp.painted_coverage(1), Some(("partial", None)));
        assert_eq!(vp.inline_at(vp.painted_value(1).unwrap().1), Some((1, 16)));
        for inline in [false, true] {
            let (_, (px, py)) = vp.painted_test(1, inline).unwrap();
            assert!(vp.test_at(px, py));
        }
        assert_eq!(break_hit(doc, &mut ed, 1., TOP + 8.), Some(1));
    }

    #[test]
    fn mounted_marks_use_themed_inks_and_are_removed_after_a_report_change() {
        let app = glory::App::memory();
        let vp = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("file.rs".into(), "first\nsecond\nthird".into());
        let doc = tabs.current().unwrap();
        let draw = || vp.render(doc, &mut Editor::default(), 700., 240., false, true, false);
        vp.coverage_marks(Some(marks(doc)));
        draw();
        app.mount(vp.widget_with(|_| {})).unwrap();
        let classes = || {
            let tree = app.tree();
            let mut pending = tree.roots().to_vec();
            let mut count = [0; 5];
            while let Some(id) = pending.pop() {
                let node = tree.node(id).unwrap();
                let descriptor = node.descriptor.view();
                for (i, class) in [
                    "dv-coverage",
                    "partial",
                    "covered",
                    "uncovered",
                    "dv-coverage-count",
                ]
                .iter()
                .enumerate()
                {
                    count[i] += usize::from(descriptor.classes.iter().any(|c| c == *class));
                }
                pending.extend_from_slice(&node.children);
            }
            count
        };
        assert_eq!(classes(), [3, 1, 1, 1, 3]);
        let settings = serde_json::json!({"workbench.colorCustomizations":{
            "testing.coveredGutterBackground":"#010203",
            "testing.uncoveredGutterBackground":"#04050688",
            "testing.coverCountBadgeBackground":"#070809",
            "testing.coverCountBadgeForeground":"#AABBCC"
        }});
        vp.set_theme(
            &Arc::new(Theme::read(settings.as_object().unwrap())),
            "rust".into(),
        );
        draw();
        app.flush().unwrap();
        assert_eq!(
            vp.lines.get_untracked()[0].chrome.coverage,
            Colors {
                hit: [1, 2, 3, 255],
                miss: [4, 5, 6, 136],
                bg: [7, 8, 9, 255],
                fg: [170, 187, 204, 255],
            }
        );
        assert_eq!(classes(), [3, 1, 1, 1, 3]);
        vp.coverage_marks(None);
        draw();
        app.flush().unwrap();
        assert_eq!(classes(), [0; 5]);
    }
}
