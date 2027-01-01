use super::*;
use crate::terminal::completion::{Item as Candidate, Kind};
use crate::terminal_metrics::Metrics;
use glory::render::{FocusMode, Rect};

const FOOTER: f64 = 26.;
const DETAILS: f64 = 50.;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TermSuggest {
    pub serial: u64,
    pub bounds: Rect,
    pub start: usize,
    pub total: usize,
    pub rows: Vec<Candidate>,
    pub selected: Option<usize>,
    pub partial: bool,
    pub details: bool,
    pub run_on_enter: bool,
    font: f64,
    row_height: f64,
    pub(crate) footer: bool,
    can_expand: bool,
}
impl TermSuggest {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        serial: u64,
        grid: Rect,
        metrics: Metrics,
        cell: (usize, usize),
        scroll_x: f64,
        items: &[Candidate],
        selected: Option<usize>,
        partial: bool,
        details: bool,
    ) -> Option<Self> {
        if items.is_empty()
            || grid.width < 1.
            || grid.height < 1.
            || ![grid.x, grid.y, grid.width, grid.height]
                .iter()
                .all(|n| n.is_finite())
        {
            return None;
        }
        let left = grid.x.max(0.);
        let bottom = grid.y + grid.height;
        let available = grid.x + grid.width - left;
        if available < 36. || bottom < 20. {
            return None;
        }
        let font = metrics.font.clamp(11., 24.);
        let width = (430. * (font / 14.).max(1.)).min(available);
        let cursor_x = grid.x + 14. + cell.1 as f64 * metrics.cw - scroll_x;
        let cursor_y = (grid.y + 6. + cell.0 as f64 * metrics.rh).clamp(0., bottom);
        let below_y = (cursor_y + metrics.rh + 2.).min(bottom);
        let above = (cursor_y - 2.).max(0.);
        let below = bottom - below_y;
        let desired = (font * 1.6).ceil().max(24.);
        let wanted =
            2. + desired * items.len().min(12) as f64 + FOOTER + if details { DETAILS } else { 0. };
        let up = below < wanted && above > below;
        let room = if up { above } else { below };
        // The terminal can be shorter than one zoomed cell. Only in this
        // case let the list cover the prompt, keeping at least one choice.
        let overlap = room < 20.;
        let space = (if overlap { bottom } else { room }) - 2.;
        let row_height = desired.min(space.floor());
        let font = font.min(row_height - 5.);
        let footer = space >= row_height + FOOTER && width >= 80.;
        let can_expand = footer && above.max(below) >= 2. + desired + FOOTER + DETAILS;
        let details = details && footer && space >= row_height + FOOTER + DETAILS;
        let chrome = if footer { FOOTER } else { 0. } + if details { DETAILS } else { 0. };
        let count = items
            .len()
            .min(12)
            .min(((space - chrome) / row_height).floor() as usize);
        let selected = selected.filter(|&i| i < items.len());
        let start = selected
            .unwrap_or(0)
            .saturating_sub(count / 2)
            .min(items.len() - count);
        let height = chrome + row_height * count as f64 + 2.;
        let bounds = Rect {
            x: cursor_x.clamp(left, (grid.x + grid.width - width).max(left)),
            y: if overlap {
                bottom - height
            } else if up {
                above - height
            } else {
                below_y
            },
            width,
            height,
        };
        Some(Self {
            serial,
            bounds,
            start,
            total: items.len(),
            rows: items[start..start + count].to_vec(),
            selected,
            partial,
            details,
            run_on_enter: false,
            font,
            row_height,
            footer,
            can_expand,
        })
    }
}

// Output supplied by the shell or filesystem never gets to create extra
// visual rows. Keep the original escaped insertion text in the controller.
fn line(text: &str) -> String {
    let mut chars = text.chars();
    let mut s: String = chars
        .by_ref()
        .take(512)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if chars.next().is_some() {
        s.push('…');
    }
    s
}

fn kind_info(kind: Kind) -> (&'static str, &'static str, &'static str) {
    match kind {
        Kind::Inline => ("Shell prediction", "prediction", "glyph ts-icon prediction"),
        Kind::Command => ("Command", "command", "glyph ts-icon command"),
        Kind::History => ("History", "term-history", "glyph ts-icon history"),
        Kind::File => ("File", "file", "glyph ts-icon file"),
        Kind::Folder => ("Folder", "folder", "glyph ts-icon folder"),
    }
}

pub(super) fn widget(state: Cage<Option<TermSuggest>>, bus: Bus) -> impl Widget {
    overlay(state, move |event| bus.send(event))
}

fn overlay(
    state: Cage<Option<TermSuggest>>,
    send: impl Fn(Action) + Clone + 'static,
) -> impl Widget {
    each(state.map(|s| s.iter().cloned().collect::<Vec<_>>()))
        .key(|s| {
            // A batch has immutable candidates, but navigation, details and
            // geometry all change without issuing another serial.
            let r = s.bounds;
            (
                s.serial,
                s.start,
                s.rows.len(),
                s.total,
                s.selected,
                s.partial,
                s.details,
                s.footer,
                s.can_expand,
                s.run_on_enter,
                [r.x, r.y, r.width, r.height, s.font, s.row_height].map(f64::to_bits),
            )
        })
        .seed(move |s| panel(s, send.clone()))
}

fn panel(s: TermSuggest, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
    let rect = s.bounds;
    let serial = s.serial;
    let mut panel = view()
        .class("term-suggest")
        .name("Terminal suggestions")
        .style(
            Style::new()
                .position(Position::Absolute)
                .left(Length::Px(rect.x))
                .top(Length::Px(rect.y))
                .width(Length::Px(rect.width))
                .height(Length::Px(rect.height)),
        );
    for (offset, item) in s.rows.iter().enumerate() {
        let index = offset + s.start;
        let focused = s.selected == Some(index);
        let class = match (focused, s.partial) {
            (true, true) => "ts-row partial",
            (true, false) => "ts-row selected",
            _ => "ts-row",
        };
        let (kind, icon, color) = kind_info(item.kind);
        let label = line(&item.label);
        let source = if item.detail.is_empty() || item.kind == Kind::Inline {
            kind.to_owned()
        } else {
            line(&item.detail)
        };
        let state = match (focused, s.partial) {
            (true, true) => ", partial selection",
            (true, false) => ", selected",
            _ => "",
        };
        let click = send.clone();
        panel = panel.fill(
            sapid::button()
                .unstyled()
                .class(class)
                .focus(FocusMode::Programmatic)
                .name(format!(
                    "{kind} {label}, {source}, {} of {}{state}",
                    index + 1,
                    s.total
                ))
                .style(Style::new().height(Length::Px(s.row_height)))
                .fill((
                    text()
                        .class(if rect.width >= 90. { color } else { "hidden" })
                        .content(if item.kind == Kind::Inline {
                            "★"
                        } else {
                            glyph(icon)
                        }),
                    text()
                        .class("ts-label")
                        .style(Style::new().font_size(s.font))
                        .content(label),
                    text()
                        .class(if rect.width >= 242. {
                            "ts-source"
                        } else {
                            "hidden"
                        })
                        .content(source),
                ))
                .on_press(move || click(Action::TermSuggest(serial, index))),
        );
    }
    if s.details {
        let item = &s.rows[s.selected.unwrap_or(s.start) - s.start];
        let kind = kind_info(item.kind).0;
        let detail = if item.kind == Kind::Inline {
            item.detail
                .strip_prefix("Inline suggestion")
                .map_or(item.detail.as_str(), |s| s.trim_start_matches(" · "))
        } else {
            &item.detail
        };
        let description = if detail.is_empty() {
            kind.to_owned()
        } else {
            format!("{kind}  ·  {}", line(detail))
        };
        panel = panel.fill(
            view()
                .class("ts-details")
                .style(Style::new().height(Length::Px(DETAILS)))
                .fill((
                    text().class("ts-description").content(description),
                    text().class("ts-insert").content(line(&item.insert)),
                )),
        );
    }
    if s.footer {
        let pos = s.selected.map_or(0, |n| n + 1);
        let runs = s.selected.is_some() && !s.partial && s.run_on_enter;
        let hint = if s.selected.is_none() {
            "↑ ↓ Select"
        } else if runs {
            if rect.width >= 300. {
                "Enter Run   ·   Tab Insert"
            } else {
                "Enter Run"
            }
        } else if s.partial {
            if rect.width >= 300. {
                "Tab Insert   ·   ↑ ↓ Select"
            } else {
                "Tab Insert"
            }
        } else if rect.width < 300. {
            "Enter Insert"
        } else {
            "Tab / Enter Insert"
        };
        let button = if rect.width < 230. {
            if s.details { "−" } else { "+" }
        } else if rect.width >= 395. {
            if s.details {
                "Hide  Ctrl+Space"
            } else {
                "Details  Ctrl+Space"
            }
        } else if s.details {
            "Hide details"
        } else {
            "Details"
        };
        panel = panel.fill(
            view()
                .class(if runs { "ts-footer run" } else { "ts-footer" })
                .name(hint)
                .style(Style::new().height(Length::Px(FOOTER)))
                .fill((
                    text()
                        .class(if rect.width >= 162. {
                            "ts-position"
                        } else {
                            "hidden"
                        })
                        .content(format!("{pos}/{}", s.total)),
                    text().class("ts-hint").content(hint),
                    sapid::button()
                        .unstyled()
                        .class(if rect.width >= 120. && (s.can_expand || s.details) {
                            "ts-toggle"
                        } else {
                            "hidden"
                        })
                        .focus(FocusMode::Programmatic)
                        .name("Toggle suggestion details (Ctrl+Space)")
                        .label(button)
                        .pressed(s.details)
                        .on_press(move || send(Action::TermSuggestDetails(serial))),
                )),
        );
    }
    panel
}

#[cfg(test)]
#[path = "terminal_suggest_ui_tests.rs"]
mod tests;
