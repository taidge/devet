//! Command markers share the PTY's row coordinates. The overview ruler uses
//! pane coordinates so horizontal scrolling cannot displace it.
use super::*;
use crate::terminal::decorations::{Projection, Settings, Status};
use crate::terminal::theme::Overlays;
use std::ops::Range;
use std::time::{Duration, Instant};

// Only retain visible, completed boundaries. Neither command input nor
// output is needed for hover feedback.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Finished {
    row: usize,
    absolute: usize,
    code: i32,
    timing: Option<(Instant, Duration)>,
}

#[derive(Clone, PartialEq, Eq)]
struct CommandTip {
    mark: Finished,
    title: String,
    detail: String,
}

fn duration_label(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    match seconds {
        0 => format!("{} ms", elapsed.as_millis()),
        1..60 => format!("{:.1} s", elapsed.as_secs_f64()),
        60..3600 => format!("{} min {} s", seconds / 60, seconds % 60),
        _ => format!("{} h {} min", seconds / 3600, seconds % 3600 / 60),
    }
}

impl CommandTip {
    fn new(mark: Finished, now: Instant) -> Self {
        let state = if mark.code == 0 {
            "succeeded"
        } else {
            "failed"
        };
        let title = format!("Command {state} · Exit code {}", mark.code);
        let detail = match mark.timing {
            Some((end, elapsed)) => {
                let seconds = now.saturating_duration_since(end).as_secs();
                let age = match seconds {
                    0..5 => "just now".to_owned(),
                    5..60 => format!("{seconds} s ago"),
                    60..3600 => format!("{} min ago", seconds / 60),
                    3600..86400 => format!("{} h ago", seconds / 3600),
                    _ => format!("{} d ago", seconds / 86400),
                };
                format!("{age} · {}", duration_label(elapsed))
            }
            None => "Show Command Actions".to_owned(),
        };
        Self {
            mark,
            title,
            detail,
        }
    }

    fn description(&self) -> String {
        format!("{}\n{}", self.title, self.detail)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Decorations {
    pub(super) settings: Cage<Settings>,
    modern: Cage<bool>,
    projection: Cage<Projection>,
    hovered: Cage<Option<usize>>,
    guide: Cage<Option<Range<usize>>>,
    finished: Cage<Vec<Finished>>,
    tooltip: Cage<Option<CommandTip>>,
    quick_fix: Cage<Option<usize>>,
    viewport: Cage<(f64, f64)>,
}

impl Decorations {
    pub(super) fn new(s: &Scope) -> Self {
        Self {
            settings: s.cage(Settings::default()),
            modern: s.cage(false),
            projection: s.cage(Projection::default()),
            hovered: s.cage(None),
            guide: s.cage(None),
            finished: s.cage(Vec::new()),
            tooltip: s.cage(None),
            quick_fix: s.cage(None),
            viewport: s.cage((0., 0.)),
        }
    }

    pub(super) fn resize(self, width: f64, height: f64) {
        set(self.viewport, (width, height));
    }

    pub(super) fn capture_finished(self, frame: &Frame, projection: &Projection) {
        let top = frame.top.max(frame.base);
        let mut done = Vec::new();
        if !projection.gutter.is_empty() {
            // The projection contains every visible prompt in document order.
            let first = frame.marks.partition_point(|m| m.row < top);
            for (&(row, _), mark) in projection.gutter.iter().zip(&frame.marks[first..]) {
                if let (Some(at), Some(end), Some(code)) = (mark.executed, mark.end, mark.exit)
                    && (mark.row..=end).contains(&at)
                {
                    done.push(Finished {
                        row,
                        absolute: mark.row,
                        code,
                        timing: mark.timing(),
                    });
                }
            }
        }
        if self
            .tooltip
            .with_untracked(|tip| tip.as_ref().is_some_and(|tip| !done.contains(&tip.mark)))
        {
            set(self.tooltip, None);
        }
        set(self.finished, done);
    }

    fn at_row(self, row: usize) -> Option<Finished> {
        self.finished.with_untracked(|list| {
            list.binary_search_by_key(&row, |m| m.row)
                .ok()
                .map(|i| list[i])
        })
    }

    pub(super) fn apply(self, projection: Projection) {
        // Re-resolve against the new viewport if the pointer did not move.
        if let Some(row) = self.hovered.get_untracked() {
            let guide = projection.guide_at(row);
            if guide.is_none() {
                set(self.hovered, None);
            }
            set(self.guide, guide);
        }
        set(self.projection, projection);
    }
}

pub(super) fn gutter_class(status: Status) -> &'static str {
    match status {
        Status::Prompt => "term-mark",
        Status::Running => "term-mark running",
        Status::Success => "term-mark passed",
        Status::Failure => "term-mark failed",
    }
}

pub(super) fn status_color(status: Status, colors: Overlays) -> Color {
    overlay_color(match status {
        Status::Prompt => colors.pending,
        Status::Running => colors.running,
        Status::Success => colors.passed,
        Status::Failure => colors.failed,
    })
}

impl TerminalPane {
    pub(crate) fn set_quick_fix(&self, row: Option<usize>) {
        let grid = self.link_view();
        set(
            self.decorations.quick_fix,
            row.filter(|&r| !grid.alternate && r < grid.rows),
        );
    }

    pub(crate) fn quick_fix_row(&self) -> Option<usize> {
        self.decorations.quick_fix.get_untracked()
    }

    // Draw the bulb from simple shapes so its size and position don't
    // depend on the shell font or on OS emoji fallback.
    pub(super) fn quick_fix_widget(self) -> impl Widget {
        let row = self.decorations.quick_fix;
        let piece = move |class: &'static str, x: f64, y: f64, w: f64, h: f64| {
            view().class(class).style(self.metrics.map(move |m| {
                let scale = (m.rh / 13.).min(1.);
                at(5.5 + x * scale, m.rh * 0.5 + y * scale)
                    .width(Length::Px(w * scale))
                    .height(Length::Px(h * scale))
                    .background(overlay_color(self.theme.get().0.overlays.bulb))
            }))
        };
        view()
            .class(row.map(|r| {
                if r.is_some() {
                    "term-quick-fix"
                } else {
                    "hidden"
                }
                .to_owned()
            }))
            .name("Terminal quick fixes available")
            .style(row.map(move |r| {
                let Some(row) = r else { return Style::new() };
                let rh = self.metrics.get().rh;
                at(3., 6. + *row as f64 * rh)
                    .height(Length::Px(rh))
                    .background(rgb(self.theme.get().0.background))
            }))
            .fill((
                piece("term-bulb-globe", -4.5, -6., 9., 9.),
                piece("term-bulb-neck", -2.5, 1., 5., 3.),
                piece("term-bulb-base", -2., 5., 4., 1.5),
            ))
    }

    pub(crate) fn has_finished_command(&self, row: usize) -> bool {
        self.decorations.at_row(row).is_some()
    }

    pub(crate) fn hover_finished_command(&self, row: Option<usize>) {
        let data = self.decorations;
        let mark = row.and_then(|i| data.at_row(i));
        if data
            .tooltip
            .with_untracked(|tip| tip.as_ref().map(|t| t.mark))
            != mark
        {
            set(
                data.tooltip,
                mark.map(|m| CommandTip::new(m, Instant::now())),
            );
        }
    }

    #[cfg(test)]
    pub(crate) fn command_tooltip(&self) -> Option<(usize, String)> {
        self.decorations
            .tooltip
            .with_untracked(|tip| tip.as_ref().map(|t| (t.mark.row, t.description())))
    }

    pub(super) fn command_highlight_widget(self) -> impl Widget {
        let tip = self.decorations.tooltip;
        view()
            .class(tip.map(|t| {
                if t.is_some() {
                    "term-command-hover"
                } else {
                    "hidden"
                }
                .to_owned()
            }))
            .style(tip.map(move |t| {
                let Some(t) = t else { return Style::new() };
                let rh = self.metrics.get().rh;
                let colors = self.theme.get().0.overlays;
                at(3., 6. + rh * t.mark.row as f64)
                    .height(Length::Px(rh))
                    .background(overlay_color(colors.hover))
                    .border_color(overlay_color(colors.focus))
            }))
    }

    pub(super) fn command_tooltip_widget(self) -> impl Widget {
        let Decorations {
            tooltip, viewport, ..
        } = self.decorations;
        view()
            .class(tooltip.map(|t| {
                match t {
                    Some(t) if t.mark.code == 0 => "term-command-tip passed",
                    Some(_) => "term-command-tip failed",
                    None => "hidden",
                }
                .to_owned()
            }))
            .name(tooltip.map(|t| t.as_ref().map(CommandTip::description).unwrap_or_default()))
            .style(tooltip.map(move |t| {
                let Some(t) = t else { return Style::new() };
                let (mut w, mut h) = viewport.get();
                let metrics = self.metrics.get();
                // A cached frame can be mounted before the first resize.
                if w <= 0. || h <= 0. {
                    let grid = self.link_view.get();
                    w = grid.cols as f64 * metrics.cw + 28.;
                    h = grid.rows as f64 * metrics.rh + 12.;
                }
                let height = (h - 4.).clamp(0., 44.);
                let width = (w - 21.).clamp(0., 262.);
                // Keep the command itself readable. Prefer its lower edge
                // and flip above it when hovering near the bottom.
                let top = 6. + t.mark.row as f64 * metrics.rh;
                let below = top + metrics.rh + 3.;
                let limit = (h - height - 2.).max(2.);
                let y = if below <= limit {
                    below
                } else {
                    (top - height - 3.).clamp(2., limit)
                };
                let colors = self.theme.get().0.overlays;
                at(17., y)
                    .width(Length::Px(width))
                    .height(Length::Px(height))
                    .background(overlay_color(colors.widget_bg))
                    .border_color(overlay_color(colors.widget_border))
            }))
            .fill((
                text()
                    .class("term-command-status")
                    .selectable(false)
                    .style(tooltip.map(move |t| {
                        let Some(t) = t else { return Style::new() };
                        let status = if t.mark.code == 0 {
                            Status::Success
                        } else {
                            Status::Failure
                        };
                        Style::new().color(status_color(status, self.theme.get().0.overlays))
                    }))
                    .content(tooltip.map(move |t| {
                        let Some(t) = t else { return String::new() };
                        let w = viewport.get().0;
                        if w < 155. {
                            format!("Exit {}", t.mark.code)
                        } else if w < 280. || t.title.len() > 35 {
                            let state = if t.mark.code == 0 {
                                "Success"
                            } else {
                                "Failed"
                            };
                            format!("{state} · Exit {}", t.mark.code)
                        } else {
                            t.title.clone()
                        }
                    })),
                text()
                    .class("term-command-time")
                    .selectable(false)
                    .style(
                        self.theme
                            .map(|(p, _)| Style::new().color(overlay_color(p.overlays.widget_fg))),
                    )
                    .content(
                        tooltip.map(|t| t.as_ref().map(|t| t.detail.clone()).unwrap_or_default()),
                    ),
            ))
    }

    pub(crate) fn set_decoration_settings(&self, settings: Settings, modern: bool) {
        set(self.decorations.settings, settings);
        set(self.decorations.modern, modern);
    }

    pub(crate) fn hover_command_guide(&self, row: Option<usize>) {
        let data = self.decorations;
        if data.hovered.get_untracked() == row {
            return;
        }
        let guide = row.and_then(|i| data.projection.with_untracked(|p| p.guide_at(i)));
        set(data.hovered, row.filter(|_| guide.is_some()));
        set(data.guide, guide);
    }

    #[cfg(test)]
    pub(crate) fn decoration_projection(&self) -> Projection {
        self.decorations.projection.get_untracked()
    }

    #[cfg(test)]
    pub(crate) fn command_guide(&self) -> Option<Range<usize>> {
        self.decorations.guide.get_untracked()
    }

    pub(super) fn guide_widget(self) -> impl Widget {
        let guide = self.decorations.guide;
        view()
            .class(guide.map(|range| {
                if range.is_some() {
                    "term-command-guide"
                } else {
                    "hidden"
                }
                .to_owned()
            }))
            .style(guide.map(move |range| {
                let Some(rows) = range else {
                    return Style::new();
                };
                let rh = self.metrics.get().rh;
                at(1., 6. + rows.start as f64 * rh)
                    .height(Length::Px(rows.len() as f64 * rh))
                    .background(overlay_color(self.theme.get().0.overlays.guide))
            }))
    }

    pub(super) fn ruler_widget(self) -> impl Widget {
        let Decorations {
            projection, modern, ..
        } = self.decorations;
        let ticks = projection.map(|p| {
            p.ticks
                .iter()
                .map(|&(y, status)| (y, status, p.tick_height))
                .collect::<Vec<_>>()
        });
        let border = self
            .theme
            .map(|(p, _)| Style::new().background(overlay_color(p.overlays.ruler_border)));
        view()
            .class(projection.map(|p| {
                if p.height == 0 {
                    "hidden"
                } else {
                    "term-ruler"
                }
                .to_owned()
            }))
            .style(projection.map(move |p| {
                Style::new()
                    .width(Length::Px(if modern.get() { 10. } else { 14. }))
                    .height(Length::Px(p.height as f64))
            }))
            .fill((
                // Separate rules keep the marks' pixel offsets independent
                // of CSS border widths, including the very first row.
                view().class("term-ruler-top").style(border),
                view().class("term-ruler-edge").style(border),
                each(ticks)
                    .key(Clone::clone)
                    .seed(move |(y, status, height)| {
                        view()
                            .class(match status {
                                Status::Prompt => "term-tick pending",
                                Status::Running => "term-tick running",
                                Status::Success => "term-tick passed",
                                Status::Failure => "term-tick failed",
                            })
                            .style(self.theme.map(move |(p, _)| {
                                Style::new()
                                    .top(Length::Px(y as f64))
                                    .height(Length::Px(height as f64))
                                    .background(status_color(status, p.overlays))
                            }))
                    }),
                view()
                    .class(projection.map(|p| {
                        if p.navigation.is_some() {
                            "term-nav-tick"
                        } else {
                            "hidden"
                        }
                        .to_owned()
                    }))
                    .style(projection.map(move |p| {
                        at(0., p.navigation.unwrap_or_default() as f64)
                            .height(Length::Px(p.tick_height as f64))
                            .background(overlay_color(self.theme.get().0.overlays.ruler_cursor))
                    })),
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::marks::Mark;
    use crate::terminal_scrollbar::Visual;
    use glory::apace::shell::WindowApp;
    use glory::render::{Query, QueryValue};

    fn frame() -> Frame {
        let command = |row, end, exit| Mark {
            row,
            command: Some(row),
            executed: Some(row),
            end,
            exit,
            ..Default::default()
        };
        Frame {
            base: 30,
            top: 30,
            cols: 60,
            lines: vec![vec![]; 10],
            marks: vec![
                command(31, Some(34), Some(0)),
                command(34, Some(37), Some(1)),
                command(37, None, None),
            ],
            ..Default::default()
        }
    }

    #[test]
    fn guide_follows_the_viewport_and_clears_when_the_command_is_gone() {
        let app = glory::App::memory();
        let pane = TerminalPane::new(app.scope());
        let mut f = frame();
        pane.frame(f.clone(), false, None);
        let projection = pane.decoration_projection();
        assert_eq!(
            projection.gutter,
            [
                (1, Status::Success),
                (4, Status::Failure),
                (7, Status::Running)
            ]
        );
        assert_eq!(pane.rows.get_untracked()[4].mark, Some("term-mark failed"));
        pane.hover_command_guide(Some(2));
        assert_eq!(pane.command_guide(), Some(1..4));
        f.top += 2;
        pane.frame(f.clone(), false, None);
        assert_eq!(pane.command_guide(), Some(2..5));
        let guides_only = Settings {
            guide: true,
            ruler: false,
            gutter: false,
        };
        pane.set_decoration_settings(guides_only, true);
        pane.frame(f.clone(), true, None);
        assert!(pane.rows.get_untracked().iter().all(|r| r.mark.is_none()));
        assert_eq!(pane.decoration_projection().height, 0);
        assert_eq!(pane.command_guide(), Some(2..5));
        pane.set_decoration_settings(
            Settings {
                guide: false,
                ..Settings::default()
            },
            false,
        );
        pane.frame(f.clone(), true, None);
        assert_eq!(pane.command_guide(), None);
        pane.set_decoration_settings(Settings::default(), false);
        pane.frame(f.clone(), true, None);
        pane.hover_command_guide(Some(2));
        assert_eq!(pane.command_guide(), Some(2..5));
        f.alternate = true;
        pane.frame(f, true, None);
        assert_eq!(pane.decoration_projection(), Projection::default());
        assert_eq!(pane.command_guide(), None);
    }

    fn nodes(app: &glory::App, grid: NodeId, class: &str) -> Vec<NodeId> {
        let tree = app.tree();
        let mut stack = vec![grid];
        let mut result = Vec::new();
        while let Some(id) = stack.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().classes.iter().any(|c| c == class) {
                result.push(id);
            }
            stack.extend_from_slice(&node.children);
        }
        result
    }

    fn bounds(app: &glory::App, id: NodeId) -> Rect {
        let (tx, rx) = std::sync::mpsc::channel();
        app.scope()
            .request(Query::Bounds(id), move |result| {
                if let Ok(QueryValue::Bounds(rect)) = result {
                    tx.send(rect).unwrap();
                }
            })
            .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        rx.try_recv().unwrap()
    }

    fn paint(win: &WindowApp) -> Vec<u8> {
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let mut raster = glory::apace::Raster::new();
        raster.draw(win.renderer()).unwrap();
        raster.pixels().to_vec()
    }

    fn pixel(image: &[u8], x: f64, y: f64) -> &[u8] {
        let i = (y as usize * 640 + x as usize) * 4;
        &image[i..i + 4]
    }

    #[test]
    fn quick_fix_replaces_only_the_prompt_marker_in_its_own_split() {
        let win = WindowApp::new();
        win.renderer().set_viewport(640, 280, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/terminal.css")
        ));
        let app = win.app();
        let a = TerminalPane::new(app.scope());
        let b = TerminalPane::new(app.scope());
        win.mount(
            view().class("terminal").fill(
                view()
                    .class("term-body")
                    .style(at(0., 0.).width(Length::Px(640.)).height(Length::Px(280.)))
                    .fill((
                        view()
                            .class("term-pane paired")
                            .fill(a.grid_widget("Left", || {})),
                        view()
                            .class("term-pane paired")
                            .fill(b.grid_widget("Right", || {})),
                    )),
            ),
        )
        .unwrap();
        let mut f = frame();
        f.marks[2].executed = None;
        for p in [a, b] {
            p.set_metrics(Metrics::new(14.));
            p.frame(f.clone(), true, None);
        }
        let plain = paint(&win);
        let left = a.grid.get_untracked().unwrap();
        let right = b.grid.get_untracked().unwrap();
        let grid = bounds(app, left);
        let rows = nodes(app, left, "term-row");
        a.set_quick_fix(Some(7));
        let lit = paint(&win);
        assert_eq!(a.quick_fix_row(), Some(7));
        assert_eq!(b.quick_fix_row(), None);
        assert!(nodes(app, right, "term-quick-fix").is_empty());
        assert_eq!(rows, nodes(app, left, "term-row"));
        let bulb = bounds(app, nodes(app, left, "term-quick-fix")[0]);
        assert_eq!(bulb.y, grid.y + 146.);
        assert!(bulb.x + bulb.width <= grid.x + 14.);
        let sample = |image: &[u8]| pixel(image, grid.x + 8., bulb.y + 8.).to_vec();
        assert_ne!(sample(&lit), sample(&plain));
        let mut palette = Palette::default();
        palette.overlays.bulb = [130, 28, 202, 255];
        a.set_terminal_theme(palette, true);
        let tinted = paint(&win);
        assert_eq!(sample(&tinted), palette.overlays.bulb);
        assert_eq!(a.quick_fix_row(), Some(7));
        assert_eq!(rows, nodes(app, left, "term-row"));
        a.set_terminal_theme(Palette::default(), true);
        for x in [14., 15., 20.] {
            for y in 0..20 {
                let y = bulb.y + y as f64;
                assert_eq!(pixel(&lit, grid.x + x, y), pixel(&plain, grid.x + x, y));
            }
        }
        a.set_horizontal(HorizontalView {
            width: 640.,
            offset: 48.,
            thumb: None,
        });
        let panned = paint(&win);
        assert_ne!(sample(&panned), sample(&lit));
        a.set_horizontal(HorizontalView::default());
        a.set_metrics(Metrics::new(17.5));
        paint(&win);
        let zoomed = bounds(app, nodes(app, left, "term-quick-fix")[0]);
        assert_eq!(zoomed.y, grid.y + 181.);
        assert_eq!(zoomed.height, 25.);
        f.top += 1;
        a.frame(f.clone(), true, None);
        assert_eq!(a.quick_fix_row(), None);
        a.set_quick_fix(Some(f.lines.len()));
        assert_eq!(a.quick_fix_row(), None);
        f.alternate = true;
        a.frame(f, true, None);
        a.set_quick_fix(Some(2));
        assert_eq!(a.quick_fix_row(), None);
    }

    #[test]
    fn tooltip_requires_a_visible_completed_command_and_expires_with_its_mark() {
        let app = glory::App::memory();
        let pane = TerminalPane::new(app.scope());
        let mut f = frame();
        let start = Instant::now();
        f.marks[1].started_at = Some(start);
        f.marks[1].finished_at = Some(start + Duration::from_millis(215));
        pane.frame(f.clone(), true, None);
        assert!(pane.has_finished_command(1));
        assert!(pane.has_finished_command(4));
        assert!(!pane.has_finished_command(7));
        pane.hover_finished_command(Some(7));
        assert_eq!(pane.command_tooltip(), None);
        pane.hover_finished_command(Some(1));
        assert!(
            pane.command_tooltip()
                .unwrap()
                .1
                .contains("Command succeeded · Exit code 0")
        );
        pane.hover_finished_command(Some(4));
        let (row, description) = pane.command_tooltip().unwrap();
        assert_eq!(row, 4);
        assert!(description.starts_with("Command failed · Exit code 1\n"));
        assert!(description.ends_with("215 ms"));
        let mark = pane.decorations.at_row(4).unwrap();
        let later = CommandTip::new(mark, start + Duration::from_secs(121));
        assert_eq!(later.detail, "2 min ago · 215 ms");
        f.top += 3;
        pane.frame(f.clone(), false, None);
        assert_eq!(pane.command_tooltip(), None);
        pane.hover_finished_command(Some(1));
        assert!(pane.command_tooltip().is_some());
        f.marks[1].executed = None;
        pane.frame(f.clone(), false, None);
        assert_eq!(pane.command_tooltip(), None);
        f.marks[1].executed = Some(34);
        f.marks[1].end = None;
        pane.frame(f, false, None);
        assert!(!pane.has_finished_command(1));
        pane.set_decoration_settings(
            Settings {
                gutter: false,
                ..Default::default()
            },
            false,
        );
        pane.frame(frame(), false, None);
        assert!(!pane.has_finished_command(1));
        assert!(!pane.has_finished_command(4));
    }

    #[test]
    fn last_row_tooltip_fits_narrow_pane_without_rebuilding_rows() {
        let win = WindowApp::new();
        win.renderer().set_viewport(640, 240, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/terminal.css")
        ));
        let app = win.app();
        let pane = TerminalPane::new(app.scope());
        win.mount(
            view().class("terminal").fill(
                view()
                    .class("term-pane")
                    .style(at(0., 0.).width(Length::Px(208.)).height(Length::Px(212.)))
                    .fill(pane.grid_widget("Small terminal", || {})),
            ),
        )
        .unwrap();
        let mut f = frame();
        f.marks[2] = Mark {
            row: 39,
            executed: Some(39),
            end: Some(39),
            exit: Some(7),
            ..Default::default()
        };
        pane.set_metrics(Metrics::new(14.));
        pane.frame(f, true, None);
        let plain = paint(&win);
        let grid = pane.grid.get_untracked().unwrap();
        let rect = bounds(app, grid);
        let rows = nodes(app, grid, "term-row");
        pane.hover_finished_command(Some(9));
        let shown = paint(&win);
        let card = bounds(app, nodes(app, grid, "term-command-tip")[0]);
        let marker = bounds(app, nodes(app, grid, "term-command-hover")[0]);
        assert_eq!(rows, nodes(app, grid, "term-row"));
        assert!(card.width > 150. && card.height >= 40.);
        assert!(card.x > marker.x + marker.width && card.y >= rect.y);
        assert!(card.y + card.height <= marker.y);
        assert!(card.x + card.width <= rect.x + rect.width + 1.);
        assert!(card.y + card.height <= rect.y + rect.height + 1.);
        for (x, y) in [(card.x + 4., card.y + 9.), (marker.x + 2., marker.y + 4.)] {
            assert_ne!(pixel(&plain, x, y), pixel(&shown, x, y));
        }
        let tip = pane.command_tooltip();
        let mut palette = Palette::default();
        palette.overlays.widget_bg = [11, 55, 133, 255];
        palette.overlays.hover = [27, 10, 144, 255];
        pane.set_terminal_theme(palette, true);
        let themed = paint(&win);
        assert_eq!(
            pixel(&themed, card.x + 4., card.y + 9.),
            &palette.overlays.widget_bg
        );
        assert_eq!(
            pixel(&themed, marker.x + 2., marker.y + 4.),
            &palette.overlays.hover
        );
        assert_eq!(pane.command_tooltip(), tip);
        assert_eq!(card, bounds(app, nodes(app, grid, "term-command-tip")[0]));
        assert_eq!(rows, nodes(app, grid, "term-row"));
        pane.hover_finished_command(None);
        paint(&win);
        assert!(nodes(app, grid, "term-command-tip").is_empty());
        assert!(nodes(app, grid, "term-command-hover").is_empty());
    }

    #[test]
    fn split_raster_keeps_ticks_pinned_and_guides_inside_moving_content() {
        let win = WindowApp::new();
        win.renderer().set_viewport(640, 280, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/terminal.css")
        ));
        let app = win.app();
        let a = TerminalPane::new(app.scope());
        let b = TerminalPane::new(app.scope());
        win.mount(
            view().class("terminal").fill(
                view()
                    .class("term-body")
                    .style(at(0., 0.).width(Length::Px(640.)).height(Length::Px(280.)))
                    .fill((
                        view()
                            .class("term-pane paired")
                            .fill(a.grid_widget("Left", || {})),
                        view()
                            .class("term-pane paired")
                            .fill(b.grid_widget("Right", || {})),
                    )),
            ),
        )
        .unwrap();
        let render =
            |pane: TerminalPane| pane.decorated_frame(frame(), true, None, &[], None, Some(36));
        for pane in [a, b] {
            pane.set_metrics(Metrics::new(14.));
        }
        a.set_decoration_settings(
            Settings {
                ruler: false,
                ..Settings::default()
            },
            false,
        );
        b.set_decoration_settings(Settings::default(), true);
        render(a);
        render(b);
        let plain = paint(&win);
        let left = a.grid.get_untracked().unwrap();
        let right = b.grid.get_untracked().unwrap();
        let grid = bounds(app, left);
        let part = |id, class: &str| bounds(app, nodes(app, id, class)[0]);
        assert!(nodes(app, left, "term-ruler").is_empty());
        assert_eq!(part(right, "term-ruler").width, 10.);
        a.set_decoration_settings(Settings::default(), false);
        render(a);
        let ticks = paint(&win);
        let ruler = part(left, "term-ruler");
        assert_eq!(ruler.width, 14.);
        assert_eq!(ruler.height, 200.);
        let edge = grid.x + grid.width;
        assert!((ruler.x + ruler.width - edge).abs() <= 1.);
        assert!((ruler.y - grid.y - 6.).abs() <= 1.);
        let p = a.decoration_projection();
        let center = |y| ruler.y + (y + p.tick_height / 2) as f64;
        for (y, status) in p.ticks.iter().copied() {
            assert_ne!(
                pixel(&ticks, edge - 2., center(y)),
                pixel(&plain, edge - 2., center(y))
            );
            assert_eq!(
                pixel(&ticks, edge - 9., center(y)) == pixel(&plain, edge - 9., center(y)),
                status == Status::Failure
            );
        }
        let nav = center(p.navigation.unwrap());
        assert_ne!(pixel(&ticks, edge - 8., nav), pixel(&plain, edge - 8., nav));
        let rows = nodes(app, left, "term-row");
        a.hover_command_guide(Some(2));
        let guided = paint(&win);
        let guide = part(left, "term-command-guide");
        assert_eq!((guide.width, guide.height), (3., 60.));
        assert_eq!(rows, nodes(app, left, "term-row"));
        assert_eq!(b.command_guide(), None);
        let x = grid.x + 2.;
        let y = grid.y + 56.;
        assert_ne!(pixel(&guided, x, y), pixel(&ticks, x, y));

        // Theme changes do not require another PTY frame, a mouse move
        // or a new projection. The other pane still has its own palette.
        let colors = Overlays {
            guide: [10, 210, 45, 255],
            ruler_border: [96, 105, 24, 255],
            ruler_cursor: [240, 18, 190, 255],
            running: [51, 107, 143, 255],
            passed: [13, 144, 205, 255],
            failed: [169, 91, 55, 255],
            ..Default::default()
        };
        let tick_nodes = nodes(app, left, "term-tick");
        let other = part(right, "term-ruler");
        a.set_terminal_theme(
            Palette {
                overlays: colors,
                ..Default::default()
            },
            false,
        );
        let updated = paint(&win);
        assert_eq!(pixel(&updated, x, y), &colors.guide);
        assert_eq!(pixel(&updated, ruler.x, ruler.y + 3.), &colors.ruler_border);
        assert_eq!(pixel(&updated, edge - 7., ruler.y), &colors.ruler_border);
        assert_eq!(pixel(&updated, edge - 8., nav), &colors.ruler_cursor);
        for &(offset, status) in &p.ticks {
            let expected = match status {
                Status::Success => colors.passed,
                Status::Running => colors.running,
                Status::Failure => colors.failed,
                Status::Prompt => colors.pending,
            };
            assert_eq!(pixel(&updated, edge - 2., center(offset)), &expected);
            let other_x = other.x + other.width - 2.;
            assert_eq!(
                pixel(&updated, other_x, center(offset)),
                pixel(&guided, other_x, center(offset)),
            );
        }
        assert_eq!(a.command_guide(), Some(1..4));
        assert_eq!(tick_nodes, nodes(app, left, "term-tick"));
        assert_eq!(rows, nodes(app, left, "term-row"));
        assert_eq!(a.decoration_projection(), p);
        a.set_terminal_theme(Palette::default(), true);
        a.set_horizontal(HorizontalView {
            width: 530.,
            offset: 45.,
            thumb: None,
        });
        let panned = paint(&win);
        assert_eq!(pixel(&panned, x, y), pixel(&ticks, x, y));
        assert_eq!(
            pixel(&panned, edge - 8., nav),
            pixel(&guided, edge - 8., nav)
        );
        assert_eq!(ruler, part(left, "term-ruler"));
        a.set_scrollbar(Some(Visual {
            y: nav - grid.y - 12.,
            width: 14.,
            height: 24.,
            hovered: true,
            dragging: true,
        }));
        let covered = paint(&win);
        assert_ne!(
            pixel(&covered, edge - 8., nav),
            pixel(&panned, edge - 8., nav)
        );
        a.set_scrollbar(None);
        a.set_horizontal(HorizontalView::default());
        a.set_metrics(Metrics::new(17.5));
        render(a);
        paint(&win);
        assert_eq!(part(left, "term-command-guide").height, 75.);
        assert_eq!(part(left, "term-ruler").height, 250.);
        assert_eq!(part(right, "term-ruler").height, 200.);
        // Line height changes the vertical projection independently from
        // font size. Horizontal tracking must not move the fixed gutter.
        let m = Metrics::with_spacing(
            14.,
            crate::terminal_metrics::Spacing {
                line_height: 1.3,
                letter_spacing: 3.,
            },
        );
        a.set_metrics(m);
        render(a);
        a.hover_finished_command(Some(4));
        paint(&win);
        let guide = part(left, "term-command-guide");
        assert_eq!(guide.height, 3. * m.rh);
        assert_eq!(guide.y, grid.y + 6. + m.rh);
        let marker = part(left, "term-command-hover");
        assert_eq!((marker.x, marker.width), (grid.x + 3., 11.));
        assert_eq!((marker.y, marker.height), (grid.y + 6. + 4. * m.rh, m.rh));
        let tip = part(left, "term-command-tip");
        assert!(tip.y >= marker.y + marker.height);
        let updated = part(left, "term-ruler");
        assert_eq!((updated.x, updated.width), (ruler.x, ruler.width));
        assert_eq!(updated.height, 10. * m.rh);
        assert_eq!(part(right, "term-ruler").height, 200.);
    }
}
