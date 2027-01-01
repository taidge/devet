//! Native diagnostic preview for either editor pane.
use super::peek_zone_ui::{self, Frame};
use super::*;
use crate::viewport::{LINE, rows};
use glory::render::{Rect, Role};
use unicode_width::UnicodeWidthChar;

#[cfg(test)]
#[path = "marker_ui_tests.rs"]
mod tests;

#[derive(Clone, Debug, PartialEq)]
pub struct Marker {
    pub token: u64,
    /// Visible pane-relative bounds, in pixels.
    pub bounds: Rect,
    pub offset: f64,
    pub full_height: f64,
    pub severity: u8,
    pub title: String,
    pub detail: String,
    pub message: String,
    pub related: Vec<(String, String)>,
    pub stale: bool,
    pub can_fix: bool,
}
#[derive(Clone, Copy)]
pub struct MarkerUi {
    pub data: Cage<Option<Marker>>,
}

fn geometry(card: &Marker) -> Frame {
    Frame {
        bounds: card.bounds,
        offset: card.offset,
        full_height: card.full_height,
    }
}

const COMPACT_WIDTH: f64 = 330.;
const SPLIT_WIDTH: f64 = 148.;
const MAX_ROWS: usize = 20;

// Estimate wrapping without measuring a native tree in the editor's layout
// pass. Hard breaks (including a final blank line) occupy their own lines.
fn wraps(text: &str, columns: usize) -> usize {
    let (mut lines, mut used) = (1, 0);
    for c in text.chars() {
        if c == '\n' {
            lines += 1;
            used = 0;
        } else {
            let cells = if c == '\t' {
                4 - used % 4
            } else {
                c.width().unwrap_or(0)
            };
            if used + cells > columns {
                lines += 1;
                used = 0;
            }
            used += cells;
        }
        if lines * 18 >= MAX_ROWS * LINE as usize {
            break;
        }
    }
    lines
}

pub(crate) fn required_rows(width: f64, height: f64, card: &Marker) -> usize {
    if !width.is_finite() || !height.is_finite() || width < 120. {
        return 0;
    }
    // Leave at least one source line visible. A compact two-row toolbar
    // and a scrollable message line need at least three editor rows.
    let limit = rows(height).min(MAX_ROWS * 5 / 4) * 4 / 5;
    if limit < 3 {
        return 0;
    }
    // Allow for the frame, padding and scrollbar. Labels use a smaller
    // variable-width font than the monospaced message.
    let columns = ((width - 36.) / 7.).floor() as usize;
    let message_columns = ((width - 36.) / 8.).floor() as usize;
    let mut pixels = if width < COMPACT_WIDTH {
        let toolbar = if width < SPLIT_WIDTH { 44 } else { 28 };
        toolbar + 3 + 6 + 4 + 18 * wraps(&card.title, columns - 3) + 4
    } else {
        34 + 3 + 14 + 4
    };
    if card.stale {
        pixels += 18 * wraps(STALE, columns);
    }
    pixels += 18 * wraps(&card.detail, columns) + 19 * wraps(&card.message, message_columns);
    for (location, message) in &card.related {
        if pixels as f64 >= limit as f64 * LINE {
            return limit;
        }
        pixels += 12 + (18 * wraps(location, columns)).max(22) + 18 * wraps(message, columns);
    }
    pixels.div_ceil(LINE as usize).min(limit)
}

const TOOLS: [(&str, &str, &str); 6] = [
    ("prev", "Previous Problem", "↑"),
    ("next", "Next Problem", "↓"),
    ("fix", "Quick Fix", "⚡"),
    ("copy", "Copy Problem Message", "⧉"),
    ("panel", "Show in Problems", "☷"),
    ("close", "Close Problem Preview", "×"),
];
const STALE: &str = "This problem is out of date.";

// Moving the source in the viewport should keep a reader's scroll position.
// Replacing the problem or revoking an action should retire the old buttons.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Layout {
    token: u64,
    severity: u8,
    stale: bool,
    fix: bool,
    wide: bool,
    compact: bool,
    split: bool,
}

impl Layout {
    fn new(marker: &Marker) -> Self {
        let width = marker.bounds.width;
        let compact = width < COMPACT_WIDTH || marker.full_height < 4. * LINE;
        Self {
            token: marker.token,
            severity: marker.severity,
            stale: marker.stale,
            fix: marker.can_fix && !marker.stale,
            wide: !compact && width >= 500.,
            compact,
            split: width < SPLIT_WIDTH,
        }
    }

    fn toolbar(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let mut tools = view().class("mk-tools");
        let token = self.token;
        for chunk in TOOLS.chunks(if self.split { 3 } else { TOOLS.len() }) {
            let mut strip = view().class("mk-strip");
            for &(op, name, icon) in chunk {
                let send = send.clone();
                let enabled = op != "fix" || self.fix;
                let (label, class) = match (self.wide, op) {
                    (true, "fix") => ("Quick Fix", "mk-tool mk-caption"),
                    (true, "copy") => ("Copy", "mk-tool mk-caption"),
                    (true, "panel") => ("Problems", "mk-tool mk-caption"),
                    _ => (icon, "mk-tool"),
                };
                strip = strip.fill(
                    sapid::button()
                        .unstyled()
                        .class(class)
                        .name(name)
                        .enabled(enabled)
                        .fill(text().selectable(false).content(label))
                        .on_press(move || {
                            if enabled {
                                send(Action::Cmd(format!("problemPeek:{token}:{op}")));
                            }
                        }),
                );
            }
            tools = tools.fill(strip);
        }
        tools
    }
}

impl MarkerUi {
    pub fn new(s: &Scope) -> Self {
        Self { data: s.cage(None) }
    }

    pub fn widget(self, bus: &Bus) -> impl Widget + use<> {
        let bus = bus.clone();
        self.body(move |action| bus.send(action))
    }

    fn body(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let data = self.data;
        each(data.map(|p| p.iter().map(Layout::new).collect::<Vec<_>>()))
            .key(Clone::clone)
            .seed(move |layout| {
                let (severity, symbol) = match layout.severity {
                    1 => ("mk-error", "⊗"),
                    2 => ("mk-warning", "⚠"),
                    _ => ("mk-info", "ⓘ"),
                };
                let title = view().class("mk-title").fill((
                    text().class("mk-symbol").selectable(false).content(symbol),
                    text().class("mk-heading").content(
                        data.map(|p| p.as_ref().map(|p| p.title.clone()).unwrap_or_default()),
                    ),
                ));
                let mut header = view().class("mk-header");
                let mut body = view()
                    .class("mk-body scroll")
                    .role(Role::Group)
                    .name("Problem Details");
                if layout.compact {
                    body = body.fill(title);
                } else {
                    header = header.fill(title);
                }
                if layout.stale {
                    body = body.fill(text().class("mk-stale").content(STALE));
                }
                let detail = text().class("mk-detail").selectable(true).content(
                    data.map(|p| p.as_ref().map(|p| p.detail.clone()).unwrap_or_default()),
                );
                let message = text().class("mk-message").selectable(true).content(
                    data.map(|p| p.as_ref().map(|p| p.message.clone()).unwrap_or_default()),
                );
                let related = {
                    let send = send.clone();
                    each(data.map(|p| {
                        p.iter()
                            .flat_map(|p| p.related.iter().cloned())
                            .enumerate()
                            .collect::<Vec<_>>()
                    }))
                    .key(Clone::clone)
                    .seed(move |(index, (location, message))| {
                        let send = send.clone();
                        let command = format!("problemPeek:{}:related:{index}", layout.token);
                        let enabled = !layout.stale;
                        view().class("mk-related").fill((
                            sapid::button()
                                .unstyled()
                                .class("mk-link")
                                .name(format!("Go to Related Location · {location}"))
                                .enabled(enabled)
                                .fill(
                                    text()
                                        .class("mk-location")
                                        .selectable(false)
                                        .content(location),
                                )
                                .on_press(move || {
                                    if enabled {
                                        send(Action::Cmd(command.clone()));
                                    }
                                }),
                            text().class("mk-context").selectable(true).content(message),
                        ))
                    })
                };
                let mut class = format!("marker-preview {severity}");
                if layout.compact {
                    class.push_str(" mk-compact");
                }
                // The clip follows the visible zone. Lay the card out at its
                // original height, even when only its final pixels are visible
                // below sticky rows. This keeps internal scroll state stable.
                let card = view()
                    .class(class)
                    .style(
                        data.map(|p| p.as_ref().map(geometry).unwrap_or_default().content_style()),
                    )
                    .fill((
                        header.fill(layout.toolbar(send.clone())),
                        body.fill((detail, message, related)),
                    ));
                peek_zone_ui::clip("Problem Preview", data, geometry, card)
            })
    }
}
