//! An embedded source editor and file tree inside an editor view zone.
use super::peek_zone_ui::{Frame, clip};
use super::*;
use crate::viewport;
use glory::render::{Rect, Role};

#[cfg(test)]
#[path = "reference_ui_tests.rs"]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Row {
    pub op: String,
    pub label: String,
    pub detail: String,
    pub group: bool,
    pub expanded: bool,
    pub selected: bool,
    pub focused: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Card {
    pub token: u64,
    pub frame: Frame,
    pub ratio: f64,
    pub title: String,
    pub detail: String,
    pub location: String,
    pub editor_focus: bool,
    pub message: String,
    pub rows: Vec<Row>,
    pub tree_focus: bool,
    pub previous_page: bool,
    pub next_page: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct ReferenceUi {
    pub data: Cage<Option<Card>>,
    pub popup: EmbeddedPopup,
    pub editor: viewport::Viewport,
    current_row: Node,
    results: Node,
}

const SPLIT_MIN: f64 = 304.;
const TWO_STRIPS: f64 = 200.;
const PATH_HEIGHT: f64 = 24.;
const GRIP_HEIGHT: f64 = 4.;
const TREE_ROW: f64 = 26.;

/// Native hit testing and CSS layout share the left edge of the 4px sash.
pub(crate) fn split_width(width: f64, ratio: f64) -> Option<f64> {
    if !width.is_finite() || width < SPLIT_MIN {
        return None;
    }
    let ratio = if ratio.is_finite() { ratio } else { 0.62 };
    Some((width * ratio).round().clamp(200., width - 104.))
}

pub(crate) fn header_height(width: f64) -> f64 {
    if width >= SPLIT_MIN {
        40.
    } else if width >= TWO_STRIPS {
        52.
    } else {
        76.
    }
}

/// Height of the source pane, including its path. Keep a complete source
/// row and at least one result when the panes are stacked.
fn preview_height(card: &Card) -> Option<f64> {
    let width = card.frame.bounds.width;
    let available = card.frame.full_height - header_height(width) - GRIP_HEIGHT;
    let min = PATH_HEIGHT + viewport::TOP + viewport::LINE;
    if !width.is_finite() || width < 120. || !available.is_finite() || available < min {
        return None;
    }
    if split_width(width, card.ratio).is_some() {
        Some(available)
    } else if available >= min + TREE_ROW {
        Some((available * 0.54).round().clamp(min, available - TREE_ROW))
    } else {
        None
    }
}

/// In owner-pane coordinates, before clipping. Scrolling the enclosing
/// document only translates the grid; it must never change its row count.
pub(crate) fn editor_rect(card: &Card) -> Option<Rect> {
    let Frame { bounds, offset, .. } = card.frame;
    if !card.message.is_empty()
        || !bounds.x.is_finite()
        || !bounds.y.is_finite()
        || !offset.is_finite()
    {
        return None;
    }
    Some(Rect {
        x: bounds.x,
        y: bounds.y - offset + header_height(bounds.width) + PATH_HEIGHT,
        width: split_width(bounds.width, card.ratio).unwrap_or(bounds.width),
        height: preview_height(card)? - PATH_HEIGHT,
    })
}

fn geometry(card: &Card) -> Frame {
    card.frame
}

// Only the command generation and structural breakpoints remount the
// buttons. Clipping, split dragging and source updates retain scroll state.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Layout {
    token: u64,
    stacked: bool,
    two_strips: bool,
    short: bool,
    previous_page: bool,
    next_page: bool,
}

type Tool = (&'static str, &'static str, &'static str);
const TOOLS: [Tool; 8] = [
    ("prev", "Previous Reference", "↑"),
    ("next", "Next Reference", "↓"),
    ("pagePrev", "Previous References Page", "‹"),
    ("pageNext", "Next References Page", "›"),
    ("open", "Open Reference", "↗"),
    ("side", "Open Reference to Side", "◫"),
    ("focus", "Toggle Peek Focus", "⇄"),
    ("close", "Close References Peek", "×"),
];

impl Layout {
    fn for_card(card: &Card) -> Self {
        let width = card.frame.bounds.width;
        let stacked = split_width(width, card.ratio).is_none();
        Self {
            token: card.token,
            stacked,
            two_strips: width < TWO_STRIPS,
            short: preview_height(card).is_none(),
            previous_page: card.previous_page,
            next_page: card.next_page,
        }
    }

    fn toolbar(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let tools: Vec<_> = TOOLS
            .into_iter()
            .filter(|(op, _, _)| match *op {
                "pagePrev" => self.previous_page,
                "pageNext" => self.next_page,
                _ => true,
            })
            .collect();
        let mut toolbar = view().class("rp-tools");
        let token = self.token;
        for chunk in tools.chunks(if self.two_strips { 4 } else { 8 }) {
            let mut strip = view().class("rp-strip");
            for &(op, label, icon) in chunk {
                let send = send.clone();
                strip = strip.fill(
                    sapid::button()
                        .unstyled()
                        .class("rp-tool")
                        .name(label)
                        .fill(text().selectable(false).content(icon))
                        .on_press(move || send(Action::Cmd(format!("referencePeek:{token}:{op}")))),
                );
            }
            toolbar = toolbar.fill(strip);
        }
        toolbar
    }
}

fn active_index(card: &Card) -> Option<usize> {
    card.rows
        .iter()
        .position(|row| row.focused)
        .or_else(|| card.rows.iter().position(|row| row.selected))
}

// ScrollIntoView also scrolls clipped ancestors, displacing the source grid
// from its pointer targets. Only move the results list when a row mounts.
fn reveal_target(s: &Scope, results: Node, data: Cage<Option<Card>>) -> Node {
    let row: Node = s.cage(None);
    let scope = s.downgrade();
    s.owner().effect(move || {
        if row.get().is_some()
            && let Some(node) = results.get()
            && let Some(scope) = scope.upgrade()
            && let Some(y) = data.with_untracked(|card| {
                let card = card.as_ref()?;
                let index = active_index(card)?;
                let frame = card.frame;
                let mut start = header_height(frame.bounds.width);
                if split_width(frame.bounds.width, card.ratio).is_none() {
                    start += preview_height(card).unwrap_or(110.);
                }
                let top = frame.offset.max(start);
                let bottom =
                    (frame.offset + frame.bounds.height).min(frame.full_height - GRIP_HEIGHT);
                let center = if bottom > top {
                    (top + bottom) / 2. - start
                } else {
                    TREE_ROW / 2.
                };
                Some(((index as f64 + 0.5) * TREE_ROW - center).max(0.))
            })
        {
            let _ = scope.action(glory::render::Action::ScrollTo { node, x: 0., y });
        }
    });
    row
}

fn tree_row(
    row: Row,
    target: Option<Node>,
    token: u64,
    send: impl Fn(Action) + 'static,
) -> impl Widget {
    let mut wrapper = view().class("rp-entry");
    if let Some(node) = target {
        wrapper = wrapper.node_ref(node);
    }
    let mut class = String::from(if row.group {
        "rp-row group"
    } else {
        "rp-row reference"
    });
    if row.selected {
        class.push_str(" selected");
    }
    if row.focused {
        class.push_str(" focused");
    }
    let command = format!("referencePeek:{token}:{}", row.op);
    let button = sapid::button()
        .unstyled()
        .class(class)
        .name(row.label.clone())
        .enabled(!row.op.is_empty())
        .pressed(if row.group {
            row.expanded
        } else {
            row.selected
        })
        .on_press(move || send(Action::Cmd(command.clone())));
    let arrow = text()
        .class("rp-arrow")
        .selectable(false)
        .content(if row.expanded { "⌄" } else { "›" });
    let label = text()
        .class("rp-label")
        .selectable(false)
        .content(row.label);
    let note = text()
        .class("rp-note")
        .selectable(false)
        .content(row.detail);
    wrapper.fill(if row.group {
        button.fill((arrow, label, note))
    } else {
        button.fill((label, note))
    })
}

impl ReferenceUi {
    pub(crate) fn new(s: &Scope) -> Self {
        let data = s.cage(None);
        let results = s.cage(None);
        Self {
            data,
            popup: EmbeddedPopup::new(s),
            editor: viewport::Viewport::new(s),
            current_row: reveal_target(s, results, data),
            results,
        }
    }

    pub(crate) fn widget(self, bus: &Bus) -> impl Widget + use<> {
        let bus = bus.clone();
        self.body(move |action| bus.send(action))
    }

    fn source(self, stacked: bool, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let data = self.data;
        let preview = view().class("rp-preview").style(data.map(move |p| {
            if stacked {
                let height = p.as_ref().and_then(preview_height).unwrap_or(110.);
                Style::new().height(Length::Px(height))
            } else {
                let width = p
                    .as_ref()
                    .and_then(|p| split_width(p.frame.bounds.width, p.ratio))
                    .unwrap_or_default();
                Style::new().width(Length::Px(width))
            }
        }));
        let content = each(data.map(|p| {
            p.iter()
                .map(|card| editor_rect(card).is_some())
                .collect::<Vec<_>>()
        }))
        .key(Clone::clone)
        .seed(move |show_editor| {
            if show_editor {
                view().class("rp-editor").fill((
                    self.editor.widget_with(send.clone()),
                    self.editor.hover.widget_with(send.clone()),
                    self.popup.widget(send.clone()),
                ))
            } else {
                view().class("rp-alert scroll").fill(
                    text()
                        .selectable(true)
                        .class("rp-message")
                        .content(data.map(|p| match p {
                            Some(p) if !p.message.is_empty() => p.message.clone(),
                            Some(_) => "Increase the preview height to show the source.".into(),
                            None => String::new(),
                        })),
                )
            }
        });
        preview.fill((
            text()
                .class("rp-location")
                .selectable(true)
                .content(data.map(|p| p.as_ref().map(|p| p.location.clone()).unwrap_or_default())),
            view()
                .class("rp-code")
                .role(Role::Group)
                .name("Reference Preview")
                .fill(content),
        ))
    }

    fn tree(self, token: u64, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let entries = each(self.data.map(|p| {
            let Some(p) = p else { return Vec::new() };
            let index = active_index(p);
            p.rows
                .iter()
                .cloned()
                .enumerate()
                .map(|(i, row)| (i, row, Some(i) == index))
                .collect()
        }))
        .key(Clone::clone)
        .seed(move |(_, row, active)| {
            tree_row(row, active.then_some(self.current_row), token, send.clone())
        });
        view()
            .class("rp-tree scroll")
            .role(Role::Group)
            .name("Reference Results")
            .node_ref(self.results)
            .fill(entries)
    }

    fn body(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let data = self.data;
        each(data.map(|p| p.iter().map(Layout::for_card).collect::<Vec<_>>()))
            .key(Clone::clone)
            .seed(move |layout| {
                let mut class = String::from("reference-peek");
                if layout.stacked {
                    class.push_str(" rp-stacked");
                }
                if layout.two_strips {
                    class.push_str(" rp-small");
                }
                if layout.short {
                    class.push_str(" rp-short");
                }
                let heading = view().class("rp-heading").fill((
                    text().class("rp-title").content(
                        data.map(|p| p.as_ref().map(|p| p.title.clone()).unwrap_or_default()),
                    ),
                    text().class("rp-count").content(
                        data.map(|p| p.as_ref().map(|p| p.detail.clone()).unwrap_or_default()),
                    ),
                ));
                let header = view()
                    .class("rp-header")
                    .style(data.map(|p| {
                        let height = p
                            .as_ref()
                            .map(|p| header_height(p.frame.bounds.width))
                            .unwrap_or_default();
                        Style::new().height(Length::Px(height))
                    }))
                    .fill((heading, layout.toolbar(send.clone())));
                let mut panes = view()
                    .class(data.map(|p| {
                        if p.as_ref().is_some_and(|p| p.tree_focus) {
                            "rp-panes tree-focus"
                        } else if p.as_ref().is_some_and(|p| p.editor_focus) {
                            "rp-panes source-focus"
                        } else {
                            "rp-panes"
                        }
                        .to_owned()
                    }))
                    .fill(self.source(layout.stacked, send.clone()));
                if !layout.stacked {
                    panes = panes.fill(
                        view()
                            .class("rp-split")
                            .role(Role::Group)
                            .name("Resize Reference Preview"),
                    );
                }
                let content = view()
                    .class(class)
                    .style(
                        data.map(|p| p.as_ref().map(geometry).unwrap_or_default().content_style()),
                    )
                    .fill((
                        view()
                            .class("rp-interior")
                            .role(Role::Group)
                            .name("References Peek Content")
                            .fill((header, panes.fill(self.tree(layout.token, send.clone())))),
                        view()
                            .class("rp-grip")
                            .role(Role::Group)
                            .name("Resize References Peek"),
                    ));
                clip("References Peek", data, geometry, content)
            })
    }
}
